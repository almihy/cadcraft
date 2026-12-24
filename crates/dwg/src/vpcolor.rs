//! Layer colours of a viewport's own (VPLAYER Color), both ways, as AutoCAD keeps them: a layer
//! whose colour some viewport changes has an extension dictionary with an XRECORD
//! `ADSK_XREC_LAYER_COLOR_OVR`, holding for each such viewport `102 {ADSK_LYR_COLOR_OVERRIDE`, the
//! viewport (335), the colour in it (420: `C2` and its RGB, or `C3` and its index) and `102 }`.

use std::collections::HashMap;

use acadrust::CadDocument;
use acadrust::objects::{ObjectType, XRecordEntry, XRecordValue};
use acadrust::types::Handle as AHandle;
use cadcraft_color::{Color, Rgb};
use cadcraft_doc::{Drawing, EntityKind};

use crate::conv::{ah, up};

const KEY: &str = "ADSK_XREC_LAYER_COLOR_OVR";
const OPEN: &str = "{ADSK_LYR_COLOR_OVERRIDE";
const CLOSE: &str = "}";

fn colour(raw: i32) -> Option<Color> {
    let v = raw.cast_unsigned();
    match v >> 24 {
        0xC2 => Some(Color::True(Rgb::from_u32(v & 0x00FF_FFFF))),
        0xC3 => u8::try_from(v & 0xFFFF).ok().filter(|i| *i > 0).map(Color::Index),
        _ => None,
    }
}

fn raw(c: Color) -> Option<i32> {
    match c {
        Color::True(rgb) => Some((0xC200_0000 | rgb.to_u32()).cast_signed()),
        Color::Index(i) => Some((0xC300_0000 | u32::from(i)).cast_signed()),
        Color::ByLayer | Color::ByBlock => None,
    }
}

/// What a layer's record holds: each viewport with the colour in it.
fn of_layer(doc: &CadDocument, layer: AHandle) -> Vec<(u64, Color)> {
    let mut out = Vec::new();
    let mut viewport = None;
    for e in doc.xrecord(layer, KEY).map(|r| r.entries.as_slice()).unwrap_or_default() {
        match (e.code, &e.value) {
            (102, _) => viewport = None,
            (330..=369, XRecordValue::Handle(h)) => viewport = Some(h.value()),
            (420, XRecordValue::Int32(v)) => {
                if let (Some(h), Some(c)) = (viewport, colour(*v)) {
                    out.push((h, c));
                }
            }
            _ => {}
        }
    }
    out
}

/// The layer colours of each viewport's own, by the viewport's handle.
pub fn read(doc: &CadDocument) -> HashMap<u64, Vec<(String, Color)>> {
    let mut out: HashMap<u64, Vec<(String, Color)>> = HashMap::new();
    for l in doc.layers.iter() {
        for (h, c) in of_layer(doc, l.handle) {
            out.entry(h).or_default().push((l.name.clone(), c));
        }
    }
    out
}

/// Every layer's record written as the drawing's viewports have it; one that says the same stays.
pub fn write(d: &Drawing, doc: &mut CadDocument) {
    let mut want: HashMap<String, Vec<(u64, Color)>> = HashMap::new();
    for e in d.layouts.iter().flat_map(|l| l.entities.iter()) {
        if let EntityKind::Viewport(v) = &e.kind {
            for (layer, c) in &v.layer_colors {
                want.entry(up(layer)).or_default().push((ah(e.handle).value(), *c));
            }
        }
    }
    let layers: Vec<(AHandle, String)> = doc.layers.iter().map(|l| (l.handle, up(&l.name))).collect();
    for (layer, name) in layers {
        let mut want = want.remove(&name).unwrap_or_default();
        let mut have = of_layer(doc, layer);
        want.sort_by_key(|(h, _)| *h);
        have.sort_by_key(|(h, _)| *h);
        if want == have {
            continue;
        }
        let record = doc.ensure_xrecord(layer, KEY);
        if let Some(ObjectType::XRecord(x)) = doc.objects.get_mut(&record) {
            x.entries.clear();
            for (h, c) in want {
                let Some(c) = raw(c) else { continue };
                x.add_entry(XRecordEntry::string(102, OPEN));
                x.add_entry(XRecordEntry::handle(335, AHandle::new(h)));
                x.add_entry(XRecordEntry::int32(420, c));
                x.add_entry(XRecordEntry::string(102, CLOSE));
            }
        }
    }
}
