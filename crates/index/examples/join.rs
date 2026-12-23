//! Join sheets' DWGs into one: `join out.dwg a.dwg b.dwg …`; `join --look a.dwg` says what is in one.
use cadcraft_doc::{EntityKind, Space};
use std::collections::BTreeMap;

fn look(d: &cadcraft_doc::Drawing) {
    let b = d.extents(&Space::Model);
    println!("  model {} in {:?}..{:?}; {} layers, {} blocks", d.model.len(), b.min, b.max, d.layers.len(), d.blocks.len());
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    for e in d.model.iter().chain(d.blocks.values().flat_map(|b| b.entities.iter())).chain(d.layouts.iter().flat_map(|l| l.entities.iter())) {
        let k = if let EntityKind::Unknown(u) = &e.kind { format!("?{}", u.dxf_type) } else { cadcraft_index::kind_of(&e.kind).to_string() };
        *kinds.entry(k).or_default() += 1;
    }
    println!("  {kinds:?}");
    for l in &d.layouts {
        println!(
            "  tab {} {} {} objects, {} {}x{} landscape={}",
            l.tab_order,
            l.name,
            l.entities.len(),
            l.page.paper,
            l.page.width_mm,
            l.page.height_mm,
            l.page.landscape
        );
        for e in l.entities.iter() {
            if let EntityKind::Viewport(v) = &e.kind {
                println!(
                    "    viewport {} at {:.1},{:.1} {:.1}x{:.1} looks at {:.1},{:.1} scale 1:{:.2} clip {:?} on {}",
                    v.id,
                    v.center.x,
                    v.center.y,
                    v.width,
                    v.height,
                    v.view_center.x,
                    v.view_center.y,
                    1.0 / v.scale(),
                    v.clip.is_some(),
                    v.on
                );
            }
        }
    }
}

fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let read = |p: &str| cadcraft_index::read(&std::fs::read(p).map_err(|e| format!("{p}: {e}"))?, p);
    if a.first().map(String::as_str) == Some("--look") {
        for p in &a[1..] {
            println!("{p}");
            look(&read(p)?);
        }
        return Ok(());
    }
    if a.first().map(String::as_str) == Some("--png") {
        for p in &a[2..] {
            let d = read(p)?;
            let stem = std::path::Path::new(p).file_stem().and_then(|s| s.to_str()).unwrap_or("x").to_string();
            for l in d.layouts.iter().filter(|l| l.entities.len() > 0) {
                let png = cadcraft_io::png(&d, &Space::Paper(l.name.clone()), 3000, 2000).map_err(|e| e.to_string())?;
                std::fs::write(format!("{}/{stem}__{}.png", a[1], l.name), png).map_err(|e| e.to_string())?;
            }
        }
        return Ok(());
    }
    let t = std::time::Instant::now();
    let mut sheets = Vec::new();
    for p in &a[1..] {
        let name = std::path::Path::new(p).file_stem().and_then(|s| s.to_str()).unwrap_or("sheet").trim_start_matches("set-").to_string();
        sheets.push(cadcraft_index::join::Sheet { name, drawing: read(p)? });
    }
    println!("read in {:.1?}", t.elapsed());
    let d = cadcraft_index::join::join(sheets)?;
    look(&d);
    let v = cadcraft_io::Version::for_acadver("AC1032").ok_or("version")?;
    let (bytes, unwritten) =
        cadcraft_io::write_noted(&d, "drawing.dwg", &cadcraft_io::SaveOptions { version: Some(v), binary: false }).map_err(|e| e.to_string())?;
    std::fs::write(&a[0], &bytes).map_err(|e| e.to_string())?;
    println!("wrote {} KB in {:.1?}; not written: {unwritten:?}", bytes.len() / 1024, t.elapsed());
    Ok(())
}
