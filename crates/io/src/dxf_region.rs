//! Regions in DXF. A REGION entity holds ACIS solid-modeler data, which no public specification
//! describes in enough detail, so CADCraft writes a region as closed LWPOLYLINEs, one per loop,
//! which every DXF reader understands. The first carries `CADCRAFT` xdata naming it a region
//! and holding its other loops (`1000 REGION`); the others are marked `1000 REGIONPART`. Reading
//! our own file builds the region back from the first and drops the others.
//!
//! Another program's REGION is read as the loops of its faces, keeping its ACIS body (its SAT text,
//! or its SAB in the data store): [`read_acis`]. While the body is its geometry, unmoved, it is
//! written back as the REGION it was ([`acis_as_read`]); one moved or edited is CADCraft's own.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

use cadcraft_doc::{
    AcisBody, Drawing, EntityKind, EntityStore, Handle, HatchLoop, LwPolyline, MAX_REGION_LOOPS, RawTag, Region, RegionAcis, Unknown,
};
use cadcraft_geom::{PolyVertex, Vec2};
use craft_dxf::Tag;

use crate::dxf_ext::{APP, xdata, xdata_list};

/// Most vertices of a region's other loops kept in xdata (its size is limited in other
/// programs); past it those loops are written as plain polylines.
const MAX_XDATA_VERTICES: usize = 300;
/// Most vertices read back per region.
const MAX_VERTICES: usize = 1_000_000;

/// One closed LWPOLYLINE: the groups after the common entity groups.
fn polyline_tags(l: &HatchLoop) -> Vec<Tag> {
    let mut t = vec![Tag::i(90, l.vertices.len() as i64), Tag::i(70, 1)];
    for v in &l.vertices {
        t.push(Tag::f(10, v.p.x));
        t.push(Tag::f(20, v.p.y));
        if v.bulge != 0.0 && v.bulge.is_finite() {
            t.push(Tag::f(42, v.bulge));
        }
    }
    t
}

/// The polylines a region is written as (each the groups after the common entity groups,
/// xdata last). The first takes the region's handle.
pub(crate) fn polylines(r: &Region) -> Vec<Vec<Tag>> {
    let Some((first, rest)) = r.loops.split_first() else { return Vec::new() };
    let in_xdata = rest.iter().map(|l| l.vertices.len()).sum::<usize>() <= MAX_XDATA_VERTICES;
    let mut main = polyline_tags(first);
    main.extend([Tag::s(1001, APP), Tag::s(1000, "REGION"), Tag::s(1002, "{"), Tag::i(1070, i64::from(first.outer))]);
    if in_xdata {
        for l in rest {
            main.extend([Tag::s(1000, "LOOP"), Tag::i(1070, i64::from(l.outer)), Tag::i(1071, l.vertices.len() as i64)]);
            for v in &l.vertices {
                main.extend([Tag::f(1010, v.p.x), Tag::f(1020, v.p.y), Tag::f(1030, 0.0), Tag::f(1040, v.bulge)]);
            }
        }
    }
    main.push(Tag::s(1002, "}"));
    let mut out = vec![main];
    for l in rest {
        let mut t = polyline_tags(l);
        if in_xdata {
            t.extend([Tag::s(1001, APP), Tag::s(1000, "REGIONPART")]);
        }
        out.push(t);
    }
    out
}

/// What a closed LWPOLYLINE read as `pl` stands for: a region CADCraft wrote, nothing (a loop
/// of such a region, read with it), or the polyline itself.
pub(crate) fn from_polyline(tags: &[Tag], pl: LwPolyline) -> Option<EntityKind> {
    let x = xdata(tags, APP);
    if x.iter().any(|t| t.code == 1000 && t.str().trim() == "REGIONPART") {
        return None;
    }
    if !x.iter().any(|t| t.code == 1000 && t.str().trim() == "REGION") {
        return Some(EntityKind::LwPolyline(pl));
    }
    let list = xdata_list(x, "REGION");
    let fin = |v: &PolyVertex| v.p.is_finite() && v.bulge.is_finite();
    let first_outer = list.iter().find(|t| t.code == 1070).is_none_or(|t| t.i64() != 0);
    let mut loops = vec![HatchLoop { flags: 0, vertices: pl.vertices.into_iter().filter(fin).collect(), outer: first_outer, sources: Vec::new() }];
    let mut total = 0usize;
    let mut cur: Option<HatchLoop> = None;
    let mut expect_flag = false;
    for t in list {
        match t.code {
            1000 if t.str().trim() == "LOOP" => {
                loops.extend(cur.take());
                if loops.len() >= MAX_REGION_LOOPS {
                    break;
                }
                cur = Some(HatchLoop { flags: 0, vertices: Vec::new(), outer: false, sources: Vec::new() });
                expect_flag = true;
            }
            1070 if expect_flag => {
                if let Some(l) = cur.as_mut() {
                    l.outer = t.i64() != 0;
                }
                expect_flag = false;
            }
            1010 => {
                if let Some(l) = cur.as_mut()
                    && total < MAX_VERTICES
                {
                    l.vertices.push(PolyVertex::new(Vec2::new(t.f64(), 0.0)));
                    total += 1;
                }
            }
            1020 => {
                if let Some(v) = cur.as_mut().and_then(|l| l.vertices.last_mut()) {
                    v.p.y = t.f64();
                }
            }
            1040 => {
                if let Some(v) = cur.as_mut().and_then(|l| l.vertices.last_mut()) {
                    v.bulge = t.f64();
                }
            }
            _ => {}
        }
    }
    loops.extend(cur);
    for l in &mut loops {
        l.vertices.retain(fin);
    }
    loops.retain(|l| l.vertices.len() >= 2);
    Some(EntityKind::Region(Region { loops, acis: None }))
}

/// Most bytes of one body's ACIS read (the data store record or SAT text).
const MAX_ACIS_BYTES: usize = 64 << 20;

/// The stores of a drawing: model space, layouts, block definitions.
fn stores_mut(d: &mut Drawing, mut f: impl FnMut(&mut EntityStore)) {
    f(&mut d.model);
    for l in &mut d.layouts {
        f(&mut l.entities);
    }
    for b in d.blocks.values_mut() {
        if b.entities.iter().any(|e| wanted(&e.kind)) {
            f(&mut Arc::make_mut(b).entities);
        }
    }
}

fn wanted(k: &EntityKind) -> bool {
    matches!(k, EntityKind::Unknown(u) if u.dxf_type.eq_ignore_ascii_case("REGION")) || matches!(k, EntityKind::Region(r) if r.acis.is_some())
}

/// The SAB of each entity the data store holds geometry for, by its handle.
fn stored_sab(d: &Drawing) -> HashMap<Handle, Vec<u8>> {
    let mut out = HashMap::new();
    for rec in cadcraft_doc::foreign::data_store_records(&d.foreign.data_store) {
        let Some(h) = cadcraft_doc::foreign::data_store_owner(rec).and_then(|t| Handle::parse_hex(t.value.trim())) else { continue };
        let mut bytes = Vec::new();
        for t in rec.iter().filter(|t| t.code == 310) {
            let hex = t.value.trim().as_bytes();
            if bytes.len() + hex.len() / 2 > MAX_ACIS_BYTES {
                bytes.clear();
                break;
            }
            for pair in hex.chunks(2) {
                let digit = |c: u8| (c as char).to_digit(16);
                if let [a, b] = pair
                    && let (Some(a), Some(b)) = (digit(*a), digit(*b))
                {
                    bytes.push((a * 16 + b) as u8);
                }
            }
        }
        if !bytes.is_empty() {
            out.insert(h, bytes);
        }
    }
    out
}

/// The SAT text a modeler entity's groups hold (groups 1 and 3 of its `AcDbModelerGeometry`,
/// deciphered when its version, group 70, is 1), if any.
fn sat_text(tags: &[RawTag]) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut version = 1;
    let mut size = 0usize;
    let marked = tags.iter().take_while(|r| r.code < 1000).any(|r| r.code == 100);
    let mut inside = !marked;
    for r in tags.iter().take_while(|r| r.code < 1000) {
        match r.code {
            100 => inside = r.value.trim().eq_ignore_ascii_case("AcDbModelerGeometry"),
            70 if inside => version = r.value.trim().parse().unwrap_or(1),
            1 if inside => lines.push(r.value.clone()),
            3 if inside => match lines.last_mut() {
                Some(l) => l.push_str(&r.value),
                None => lines.push(r.value.clone()),
            },
            _ => continue,
        }
        size = size.saturating_add(r.value.len());
        if size > MAX_ACIS_BYTES {
            return None;
        }
    }
    if lines.is_empty() {
        return None;
    }
    let text = lines.join("\n");
    let text = if version == 1 { cadcraft_dwg::acadrust::entities::AcisData::decode_sat(&text) } else { text };
    let text = cadcraft_dwg::acadrust::entities::AcisData::strip_sat_terminator(&text);
    (!text.trim().is_empty()).then_some(text)
}

/// Each REGION of another program in a drawing read from a DXF, made a region of its faces'
/// loops keeping its body (SAT text in its groups, or SAB in the data store). One whose body can't
/// be followed stays as read.
pub(crate) fn read_acis(d: &mut Drawing) {
    let any = |s: &EntityStore| s.iter().any(|e| matches!(&e.kind, EntityKind::Unknown(u) if u.dxf_type.eq_ignore_ascii_case("REGION")));
    if !(any(&d.model) || d.layouts.iter().any(|l| any(&l.entities)) || d.blocks.values().any(|b| any(&b.entities))) {
        return;
    }
    let sab = stored_sab(d);
    stores_mut(d, |store| {
        let found: Vec<(Handle, Unknown)> = store
            .iter()
            .filter_map(|e| match &e.kind {
                EntityKind::Unknown(u) if u.dxf_type.eq_ignore_ascii_case("REGION") => Some((e.handle, u.clone())),
                _ => None,
            })
            .collect();
        for (h, u) in found {
            let made = match (sat_text(&u.tags), sab.get(&h)) {
                (Some(t), _) => cadcraft_dwg::acis_region::region_from_sat(&t).map(|r| (AcisBody::Sat(t.as_str().into()), r)),
                (None, Some(b)) => cadcraft_dwg::acis_region::region_from_sab(b).map(|r| (AcisBody::Sab(b.as_slice().into()), r)),
                (None, None) => None,
            };
            if let Some((body, r)) = made {
                let acis = RegionAcis { body, loops: r.loops.clone(), groups: u };
                store.modify(h, |e| e.kind = EntityKind::Region(Region { loops: r.loops, acis: Some(Arc::new(acis)) }));
            }
        }
    });
}

/// The drawing as its DXF is written: each region whose body is still its geometry, unmoved, as
/// the REGION it was read as (its groups; a SAB body's record put in the data store when the
/// drawing has none for it). Before 2013 (`modern` false) a DXF has no data store: a region of
/// SAB stays CADCraft's own, as does one moved or edited.
pub(crate) fn acis_as_read(d: &Drawing, modern: bool) -> Cow<'_, Drawing> {
    let any = |s: &EntityStore| s.iter().any(|e| matches!(&e.kind, EntityKind::Region(r) if r.acis.is_some()));
    if !(any(&d.model) || d.layouts.iter().any(|l| any(&l.entities)) || d.blocks.values().any(|b| any(&b.entities))) {
        return Cow::Borrowed(d);
    }
    let stored = d.foreign.data_store_entities();
    let mut out = d.clone();
    let mut records: Vec<RawTag> = Vec::new();
    stores_mut(&mut out, |store| {
        let swap: Vec<(Handle, Unknown, Option<Arc<[u8]>>)> = store
            .iter()
            .filter_map(|e| {
                let EntityKind::Region(r) = &e.kind else { return None };
                let (a, delta) = r.acis_now()?;
                if delta != Vec2::ZERO {
                    return None;
                }
                match &a.body {
                    AcisBody::Sat(_) if cadcraft_doc::foreign::has_sat_text(&a.groups.tags) => Some((e.handle, a.groups.clone(), None)),
                    AcisBody::Sab(b) if modern => Some((e.handle, sab_groups(&a.groups), (!stored.contains(&e.handle)).then(|| b.clone()))),
                    _ => None,
                }
            })
            .collect();
        for (h, u, record) in swap {
            if let Some(b) = record {
                records.extend(cadcraft_dwg::data_store_record(h, &b));
            }
            store.modify(h, |e| e.kind = EntityKind::Unknown(u));
        }
    });
    if !records.is_empty() {
        let f = Arc::make_mut(&mut out.foreign);
        if f.data_store.is_empty() {
            f.data_store = cadcraft_dwg::data_store_head();
        }
        f.data_store.extend(records);
    }
    Cow::Owned(out)
}

/// A modeler entity's groups marking its geometry as in the data store (SAT text, if it had any,
/// taken out).
fn sab_groups(u: &Unknown) -> Unknown {
    if !cadcraft_doc::foreign::has_sat_text(&u.tags) && u.tags.iter().any(|t| t.code == 290) {
        return u.clone();
    }
    let mut tags: Vec<RawTag> = Vec::new();
    let mut inside = false;
    for t in &u.tags {
        if t.code == 100 {
            inside = t.value.trim().eq_ignore_ascii_case("AcDbModelerGeometry");
            tags.push(t.clone());
            if inside {
                tags.push(RawTag { code: 290, value: "0".into() });
                tags.push(RawTag { code: 2, value: "{00000000-0000-0000-0000-000000000000}".into() });
            }
            continue;
        }
        if inside && t.code < 1000 {
            continue;
        }
        tags.push(t.clone());
    }
    Unknown { dxf_type: u.dxf_type.clone(), tags }
}
