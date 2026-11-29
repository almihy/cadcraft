//! Dump the ACIS of a DWG's regions as SAT text: `sab_dump file.dwg [handle]`.
fn main() -> Result<(), String> {
    let path = std::env::args().nth(1).ok_or("usage: sab_dump file.dwg [handle]")?;
    let want = std::env::args().nth(2);
    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
    let r = acadrust::DwgReader::from_stream_with_options(std::io::Cursor::new(&bytes[..]), acadrust::DwgReadOptions::failsafe())
        .read_with_stats()
        .map_err(|e| e.to_string())?;
    let mut n = 0;
    for e in r.document.entities() {
        let acadrust::EntityType::Region(g) = e else { continue };
        n += 1;
        let h = format!("{:X}", g.common.handle.value());
        if want.as_deref().is_some_and(|w| !w.eq_ignore_ascii_case(&h)) {
            continue;
        }
        let a = &g.acis_data;
        println!("== {h} layer {} sat {} sab {} binary {} version {:?}", g.common.layer, a.sat_data.len(), a.sab_data.len(), a.is_binary, a.version);
        if want.is_some() || n == 1 {
            match acadrust::entities::acis::SabReader::read(&a.sab_data) {
                Ok(doc) => {
                    for rec in &doc.records {
                        println!("{} {} {:?}", rec.index, rec.entity_type, rec.tokens);
                    }
                }
                Err(e) => println!("SAB error: {e:?}"),
            }
        }
    }
    println!("{n} regions");
    Ok(())
}
