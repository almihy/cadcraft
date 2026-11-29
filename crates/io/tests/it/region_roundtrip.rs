//! Regions survive DXF save and reopen (#510). REGION's own data is ACIS, which no public
//! specification covers, so a region is written as closed polylines (one per loop) that every
//! DXF reader shows; `CADCRAFT` xdata on the first lets CADCraft read the region back whole.
//! Another program's REGION is read as its loops and written back as its ACIS body; hostile xdata
//! doesn't panic.

use cadcraft_doc::{Common, Drawing, EntityKind, HatchLoop, Region, Space};
use cadcraft_geom::{PolyVertex, Vec2};
use craft_dxf::{records, sections};

fn regions(d: &Drawing) -> Vec<Region> {
    d.model
        .iter()
        .filter_map(|e| match &e.kind {
            EntityKind::Region(r) => Some(r.clone()),
            _ => None,
        })
        .collect()
}

fn square(x: f64, y: f64, s: f64, outer: bool) -> HatchLoop {
    let v = |a: f64, b: f64| PolyVertex::new(Vec2::new(a, b));
    HatchLoop { flags: 0, vertices: vec![v(x, y), v(x + s, y), v(x + s, y + s), v(x, y + s)], outer, sources: Vec::new() }
}

#[test]
fn region_with_islands_survives_save_and_reopen() {
    let mut d = Drawing::new_imperial();
    // A square with a round hole and a square island in it, and a second square piece.
    let hole = HatchLoop {
        flags: 0,
        vertices: vec![PolyVertex::with_bulge(Vec2::new(3.0, 5.0), 1.0), PolyVertex::with_bulge(Vec2::new(7.0, 5.0), 1.0)],
        outer: false,
        sources: Vec::new(),
    };
    let r = Region { loops: vec![square(0.0, 0.0, 10.0, true), hole, square(4.5, 4.5, 1.0, true), square(20.0, 0.0, 2.0, true)], acis: None };
    let h = d.add(&Space::Model, Common { layer: "Areas".into(), ..Common::default() }, EntityKind::Region(r.clone())).unwrap();
    let plain = d
        .add(
            &Space::Model,
            Common::default(),
            EntityKind::LwPolyline(cadcraft_doc::LwPolyline {
                vertices: square(50.0, 0.0, 1.0, true).vertices,
                closed: true,
                const_width: 0.0,
                elevation: 0.0,
                plinegen: false,
            }),
        )
        .unwrap();

    let saved = cadcraft_io::write_dxf(&d);
    let back = cadcraft_io::read_dxf(saved.as_bytes()).unwrap();
    assert_eq!(regions(&back), vec![r.clone()]);
    assert_eq!(back.model.len(), 2, "the loops come back as one region, the plain polyline stays");
    let e = back.entity(h).unwrap();
    assert_eq!(e.common.layer, "Areas");
    assert!(matches!(back.entity(plain).unwrap().kind, EntityKind::LwPolyline(_)));

    // Other readers see four closed polylines on the region's layer.
    let tags = craft_dxf::parse(saved.as_bytes()).unwrap();
    let ents = records(&sections(&tags).into_iter().find(|s| s.name == "ENTITIES").unwrap().tags);
    let polys: Vec<_> = ents.iter().filter(|(k, _)| k == "LWPOLYLINE").collect();
    assert_eq!(polys.len(), 5);
    assert_eq!(polys.iter().filter(|(_, t)| t.iter().any(|g| g.code == 8 && g.str() == "Areas")).count(), 4);
    assert!(!ents.iter().any(|(k, _)| k == "REGION"));

    // Saving again is stable.
    let again = cadcraft_io::read_dxf(cadcraft_io::write_dxf(&back).as_bytes()).unwrap();
    assert_eq!(regions(&again), vec![r]);
}

#[test]
fn foreign_region_stays_unknown() {
    let text = "0\nSECTION\n2\nENTITIES\n0\nREGION\n5\n2B\n100\nAcDbEntity\n8\n0\n100\nAcDbModelerGeometry\n70\n1\n1\nabc\n0\nENDSEC\n0\nEOF\n";
    let d = cadcraft_io::read_dxf(text.as_bytes()).unwrap();
    assert!(matches!(&d.model.iter().next().unwrap().kind, EntityKind::Unknown(u) if u.dxf_type == "REGION"));
}

#[test]
fn hostile_region_xdata_does_not_panic() {
    let mut t = String::from("0\nSECTION\n2\nENTITIES\n");
    t.push_str("0\nLWPOLYLINE\n5\n30\n8\n0\n90\n2\n70\n1\n10\n0\n20\n0\n10\n1\n20\n1\n1001\nCADCRAFT\n1000\nREGION\n1002\n{\n");
    for _ in 0..12_000 {
        t.push_str("1000\nLOOP\n1070\n7\n1071\n-1\n1010\nnan\n1020\ninf\n1040\n1e308\n1010\n1\n1020\n2\n");
    }
    t.push_str("0\nLWPOLYLINE\n5\n31\n8\n0\n90\n1\n10\nnan\n1001\nCADCRAFT\n1000\nREGION\n");
    t.push_str("0\nLWPOLYLINE\n5\n32\n8\n0\n90\n1\n10\n0\n1001\nCADCRAFT\n1000\nREGIONPART\n");
    t.push_str("0\nENDSEC\n0\nEOF\n");
    let d = cadcraft_io::read_dxf(t.as_bytes()).unwrap();
    for r in regions(&d) {
        assert!(r.loops.len() <= cadcraft_doc::MAX_REGION_LOOPS);
        let _ = r.area();
        let _ = r.props();
    }
    let _ = cadcraft_io::write_dxf(&d);
    let _ = cadcraft_render::build(&d, &Space::Model, &cadcraft_render::Options::default());
}

/// The test file's own region body: a 10 × 10 square under a half circle, with a round hole.
const SAT: &str = include_str!("../../../dwg/tests/region.sat");

fn area() -> f64 {
    100.0 + std::f64::consts::PI * 12.5 - std::f64::consts::PI * 4.0
}

/// A DXF holding one REGION of another program's, its body as SAT text (the version 1 cipher).
fn foreign_dxf() -> String {
    let mut groups = String::new();
    for line in SAT.lines().filter(|l| !l.starts_with("End-of")) {
        groups.push_str(&format!("1\n{}\n", acadrust::entities::AcisData::encode_sat(line)));
    }
    format!(
        "0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1015\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n\
         0\nREGION\n5\n2B\n100\nAcDbEntity\n8\nWALLS\n100\nAcDbModelerGeometry\n70\n1\n{groups}0\nENDSEC\n0\nEOF\n"
    )
}

/// The ACIS regions of a drawing: (loops, area, whether its body is SAB).
fn acis(d: &Drawing) -> Vec<(usize, f64, bool)> {
    regions(d).iter().filter_map(|r| r.acis.as_ref().map(|a| (r.loops.len(), r.area(), matches!(a.body, cadcraft_doc::AcisBody::Sab(_))))).collect()
}

#[test]
fn a_foreign_dxf_region_is_read_as_its_loops_and_written_back_as_its_body() {
    let d = cadcraft_io::read_dxf(foreign_dxf().as_bytes()).unwrap();
    let got = acis(&d);
    assert_eq!(got.len(), 1, "{:?}", d.model.iter().map(|e| e.kind.dxf_name()).collect::<Vec<_>>());
    assert_eq!(got[0].0, 2);
    assert!((got[0].1 - area()).abs() < 1e-6);
    // Saved as a DXF of 2000 (SAT text) and as a DWG of 2018 and of 2000: the REGION it was, read
    // back the same.
    let dxf = cadcraft_io::write_with(&d, "a.dxf", &cadcraft_io::SaveOptions { version: Some(cadcraft_io::Version::R2000), binary: false }).unwrap();
    let text = String::from_utf8_lossy(&dxf).to_string();
    assert!(text.lines().any(|l| l.trim() == "REGION") && !text.contains("REGIONPART"), "written as the REGION it was");
    assert_eq!(acis(&cadcraft_io::read_dxf(&dxf).unwrap()).len(), 1);
    for v in [cadcraft_io::Version::R2018, cadcraft_io::Version::R2000] {
        let dwg = cadcraft_io::write_with(&d, "a.dwg", &cadcraft_io::SaveOptions { version: Some(v), binary: false }).unwrap();
        let back = cadcraft_io::read(&dwg, "a.dwg").unwrap();
        let got = acis(&back);
        assert_eq!(got.len(), 1, "{v:?}");
        assert!((got[0].1 - area()).abs() < 1e-6, "{v:?}");
        // And from that DWG to a DXF of 2018: its body (SAB from 2013) in the data store.
        if v == cadcraft_io::Version::R2018 {
            let dxf = cadcraft_io::write_with(&back, "b.dxf", &cadcraft_io::SaveOptions { version: Some(v), binary: false }).unwrap();
            let again = cadcraft_io::read_dxf(&dxf).unwrap();
            let got = acis(&again);
            assert_eq!(got.len(), 1, "DWG to DXF keeps the REGION");
            assert!((got[0].1 - area()).abs() < 1e-6);
        }
    }
}

#[test]
fn a_drawing_with_no_file_writes_a_sab_region_with_its_data_store_record() {
    // As a drawing index's pack is opened: the region and its body, nothing of the file.
    let doc = acadrust::entities::acis::SatDocument::parse(SAT).unwrap();
    let sab = acadrust::entities::acis::SabWriter::write(&doc);
    let r = cadcraft_dwg::acis_region::region_from_sab(&sab).unwrap();
    let groups = cadcraft_doc::Unknown { dxf_type: "REGION".into(), tags: Vec::new() };
    let a = cadcraft_doc::RegionAcis { body: cadcraft_doc::AcisBody::Sab(sab.as_slice().into()), loops: r.loops.clone(), groups };
    let mut d = Drawing::new_metric();
    d.add(&Space::Model, Common::default(), EntityKind::Region(Region { loops: r.loops, acis: Some(std::sync::Arc::new(a)) })).unwrap();
    let dxf = cadcraft_io::write_with(&d, "a.dxf", &cadcraft_io::SaveOptions { version: Some(cadcraft_io::Version::R2018), binary: false }).unwrap();
    let text = String::from_utf8_lossy(&dxf).to_string();
    assert!(text.contains("ACDSRECORD"), "its record in the data store");
    let got = acis(&cadcraft_io::read_dxf(&dxf).unwrap());
    assert_eq!(got, vec![(2, got[0].1, true)]);
    assert!((got[0].1 - area()).abs() < 1e-6);
    // A DXF of 2000 has no data store: CADCraft's own region (closed polylines) instead.
    let old = cadcraft_io::write_with(&d, "a.dxf", &cadcraft_io::SaveOptions { version: Some(cadcraft_io::Version::R2000), binary: false }).unwrap();
    let back = cadcraft_io::read_dxf(&old).unwrap();
    assert_eq!(regions(&back).len(), 1);
    assert!((regions(&back)[0].area() - area()).abs() < 1e-6);
}
