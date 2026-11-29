//! A DWG's regions decoded from their ACIS, against a list of each one's box, area and perimeter
//! (tab separated: handle, layer, min x, min y, max x, max y, area, perimeter):
//! `regions_check file.dwg list.txt`.
use cadcraft_dwg::acis_region::{region_from_sab, region_from_sat};

fn main() -> Result<(), String> {
    let path = std::env::args().nth(1).ok_or("usage: regions_check file.dwg list.txt")?;
    let list = std::env::args().nth(2).ok_or("usage: regions_check file.dwg list.txt")?;
    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
    let r = acadrust::DwgReader::from_stream_with_options(std::io::Cursor::new(&bytes[..]), acadrust::DwgReadOptions::failsafe())
        .read_with_stats()
        .map_err(|e| e.to_string())?;
    let mut decoded = std::collections::HashMap::new();
    for e in r.document.entities() {
        let acadrust::EntityType::Region(g) = e else { continue };
        let a = &g.acis_data;
        let reg = if a.sab_data.is_empty() { region_from_sat(&a.sat_data) } else { region_from_sab(&a.sab_data) };
        decoded.insert(format!("{:X}", g.common.handle.value()), reg);
    }
    let text = std::fs::read_to_string(&list).map_err(|e| e.to_string())?;
    let (mut ok, mut n) = (0, 0);
    for line in text.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 8 {
            continue;
        }
        n += 1;
        let num = |i: usize| f[i].trim().parse::<f64>().unwrap_or(f64::NAN);
        let (x0, y0, x1, y1, area, per) = (num(2), num(3), num(4), num(5), num(6), num(7));
        match decoded.get(f[0].trim()) {
            Some(Some(reg)) => {
                let p = reg.props();
                let b = p.bounds;
                let dbox = [(b.min.x - x0).abs(), (b.min.y - y0).abs(), (b.max.x - x1).abs(), (b.max.y - y1).abs()].into_iter().fold(0.0, f64::max);
                let da = (p.area - area).abs() / area.abs().max(1e-12);
                let good = dbox <= 1e-3 && da <= 1e-3;
                if good {
                    ok += 1;
                }
                println!(
                    "{} {} {} loops {} box off {:.6} area {:.6} vs {:.6} ({:.5}%) perim {:.4} vs {:.4}",
                    if good { "OK " } else { "BAD" },
                    f[0],
                    f[1],
                    reg.loops.len(),
                    dbox,
                    p.area,
                    area,
                    da * 100.0,
                    p.perimeter,
                    per
                );
            }
            Some(None) => println!("BAD {} {} not decoded", f[0], f[1]),
            None => println!("BAD {} {} not in the file", f[0], f[1]),
        }
    }
    println!("{ok} of {n} match (box within 1 mm, area within 0.1%)");
    Ok(())
}
