//! Drawings of a set joined into one: a layout a sheet, and the sheets' models side by side in model space.
//!
//! Revit writes a set as a DWG a sheet; what a contractor works in is one DWG with a tab a sheet. Each drawing's
//! layouts become tabs of the one drawing, named after its sheet, and its model space is moved along X past the ones
//! before it, by a round distance and never in Y or in scale, so grids stay in line from plan to plan; its viewports look
//! where their part of the model now is.
//!
//! Layers of one name are one (a set comes of one export, with one setup). A style, a linetype or a block of a name
//! already there is the same one when it draws the same, and is given a name of its own when it does not: Revit numbers
//! its text styles anew in each file, so one name may be two widths of letter, and two sheets may each have a block of
//! one name. Neither is drawn as the other's.
//!
//! The model's light fills (a plan's rooms, coloured for white paper) are dark in model space and as they were on the
//! sheets ([`fills_by_ground`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use cadcraft_color::{Color, Rgb};
use cadcraft_doc::{
    BlockBoundsCache, Drawing, Entity, EntityKind, EntityStore, Handle, Layer, Layout, Lineweight, PageSetup, Space, Viewport, entity_bounds_cached,
};
use cadcraft_geom::{Bounds2, Mat3, Vec2};
use cadcraft_render::paper::PAPER_SIZES;

/// A sheet to join: the name its tab gets, and its drawing.
pub struct Sheet {
    pub name: String,
    pub drawing: Drawing,
}

/// One drawing of `sheets`, in their order.
pub fn join(sheets: Vec<Sheet>) -> Result<Drawing, String> {
    let mut sheets = sheets.into_iter();
    let first = sheets.next().ok_or("no sheets to join")?;
    let mut d = first.drawing;
    let unit = paper_unit(&d);
    let mut taken = BTreeSet::from(["MODEL".to_string()]);
    let mut at = d.extents(&Space::Model);
    let mut mine = drawn(std::mem::take(&mut d.layouts));
    if mine.is_empty() {
        return Err(format!("the drawing of {} has no sheet in it", first.name));
    }
    name_tabs(&mut mine, &first.name, &mut taken, 0);
    d.layouts = mine;
    for mut l in std::mem::take(&mut d.layouts) {
        page(&mut d, &mut l, unit);
        d.layouts.push(l);
    }
    d.active_layout = d.layouts.first().map(|l| l.name.clone());
    for s in sheets {
        at = add(&mut d, s, at, &mut taken)?;
    }
    fills_by_ground(&mut d);
    frames_unprinted(&mut d);
    Ok(d)
}

/// Model space is dark in a CAD program and a sheet is white, and the lines and text over a fill are white on the one
/// and black on the other: a room's pale fill, right on the sheet, hides them in model space. So each light fill of the
/// model goes by its layer's colour, on a layer of its own for each colour, which is dark; and each sheet's viewport has
/// that layer in the pale colour, so the sheets are as Revit drew them. A fill in a block a sheet draws too stays.
fn fills_by_ground(d: &mut Drawing) {
    let ground = cadcraft_render::raster::RasterOptions::DARK_BACKGROUND;
    let layers: HashMap<String, Layer> = d.layers.iter().map(|l| (l.name.to_uppercase(), l.clone())).collect();
    let mut taken: BTreeSet<String> = layers.keys().cloned().collect();
    // The new layers, by the layer the fills were on and their colour: each with that layer's name.
    let mut new: BTreeMap<(String, u32), (Layer, String, Rgb)> = BTreeMap::new();
    let mut moved = |e: &Entity| -> Option<String> {
        let EntityKind::Hatch(h) = &e.kind else { return None };
        if !(h.solid || h.pattern.eq_ignore_ascii_case("SOLID")) || h.gradient.is_some() {
            return None;
        }
        let on = layers.get(&e.common.layer.to_uppercase())?;
        let own = if e.common.color == Color::ByLayer { on.color } else { e.common.color };
        let pale = match own {
            Color::True(c) => c,
            Color::Index(i) if i != 7 => cadcraft_color::aci_rgb(i),
            _ => return None,
        };
        let dark = cadcraft_color::area_rgb(pale, ground);
        // On layer 0 a block's fill is on the layer of the block.
        if dark == pale || on.name == "0" {
            return None;
        }
        let (layer, ..) = new.entry((on.name.to_uppercase(), pale.to_u32())).or_insert_with(|| {
            let name = free(&format!("{}-{}", on.name, pale.hex().trim_start_matches('#').to_uppercase()), &mut taken);
            (Layer { name, color: Color::True(dark), ..on.clone() }, on.name.clone(), pale)
        });
        Some(layer.name.clone())
    };
    let mut refill = |s: &EntityStore| -> Option<EntityStore> {
        let mut any = false;
        let mut out = EntityStore::new();
        for e in s.iter() {
            let mut e = (**e).clone();
            if let Some(layer) = moved(&e) {
                (e.common.layer, e.common.color) = (layer, Color::ByLayer);
                any = true;
            }
            out.push(e);
        }
        any.then_some(out)
    };
    if let Some(m) = refill(&d.model) {
        d.model = m;
    }
    let on_model = drawn_by(d, std::iter::once(&d.model));
    let on_sheets = drawn_by(d, d.layouts.iter().map(|l| &l.entities));
    for (n, b) in &mut d.blocks {
        let n = n.to_uppercase();
        if on_model.contains(&n)
            && !on_sheets.contains(&n)
            && let Some(ents) = refill(&b.entities)
        {
            Arc::make_mut(b).entities = ents;
        }
    }
    for l in &mut d.layouts {
        let views: Vec<Handle> = l.entities.iter().filter(|e| matches!(&e.kind, EntityKind::Viewport(v) if v.id != 1)).map(|e| e.handle).collect();
        for h in views {
            l.entities.modify(h, |e| {
                let EntityKind::Viewport(v) = &mut e.kind else { return };
                for (layer, was, pale) in new.values() {
                    let own = v.layer_colors.iter().find(|(n, _)| n.eq_ignore_ascii_case(was)).map(|(_, c)| *c);
                    v.layer_colors.push((layer.name.clone(), own.unwrap_or(Color::True(*pale))));
                    if v.frozen_layers.iter().any(|n| n.eq_ignore_ascii_case(was)) {
                        v.frozen_layers.push(layer.name.clone());
                    }
                }
            });
        }
    }
    d.layers.extend(new.into_values().map(|(l, ..)| l));
}

/// The blocks these entities draw, and those within them, by their names in capitals.
fn drawn_by<'a>(d: &Drawing, stores: impl Iterator<Item = &'a EntityStore>) -> BTreeSet<String> {
    let names = |s: &EntityStore| -> Vec<String> {
        let of = |e: &Entity| match &e.kind {
            EntityKind::Insert(i) => Some(i.block.to_uppercase()),
            EntityKind::Dimension(x) => x.block.as_ref().map(|b| b.to_uppercase()),
            EntityKind::MLeader(m) => m.block.as_ref().map(|b| b.block.to_uppercase()),
            _ => None,
        };
        s.iter().filter_map(|e| of(e)).collect()
    };
    let blocks: HashMap<String, &EntityStore> = d.blocks.iter().map(|(n, b)| (n.to_uppercase(), &b.entities)).collect();
    let mut todo: Vec<String> = stores.flat_map(names).collect();
    let mut out = BTreeSet::new();
    while let Some(n) = todo.pop() {
        if let Some(s) = blocks.get(&n)
            && out.insert(n)
        {
            todo.extend(names(s));
        }
    }
    out
}

/// The layer of the viewports whose own layer holds other things too.
const FRAMES: &str = "VPORTS";

/// No viewport prints its frame, nor the line it is clipped by, as none is on the sheet in Revit. The layer they are on
/// is set not to print when nothing else is on it; else they go to one of their own that does not.
fn frames_unprinted(d: &mut Drawing) {
    let mut frames: BTreeSet<Handle> = BTreeSet::new();
    for e in d.layouts.iter().flat_map(|l| l.entities.iter()) {
        if let EntityKind::Viewport(v) = &e.kind {
            frames.insert(e.handle);
            frames.extend(v.clip);
        }
    }
    let on_sheets = d.layouts.iter().flat_map(|l| l.entities.iter()).filter(|e| !frames.contains(&e.handle));
    let in_blocks = d.blocks.values().flat_map(|b| b.entities.iter());
    let others: BTreeSet<String> = on_sheets.chain(d.model.iter()).chain(in_blocks).map(|e| e.common.layer.to_uppercase()).collect();
    // "0" is every drawing's, for whatever comes next.
    let shared = |layer: &str| layer == "0" || others.contains(&layer.to_uppercase());
    let mut layouts = std::mem::take(&mut d.layouts);
    let mut unprinted: BTreeSet<String> = BTreeSet::new();
    for l in &mut layouts {
        let own: Vec<(Handle, String)> = l
            .entities
            .iter()
            .filter(|e| frames.contains(&e.handle) && !matches!(&e.kind, EntityKind::Viewport(v) if v.id == 1))
            .map(|e| (e.handle, e.common.layer.clone()))
            .collect();
        for (h, layer) in own {
            if shared(&layer) {
                l.entities.modify(h, |e| e.common.layer = FRAMES.into());
                unprinted.insert(FRAMES.into());
            } else {
                unprinted.insert(layer.to_uppercase());
            }
        }
    }
    d.layouts = layouts;
    if unprinted.contains(FRAMES) {
        d.ensure_layer(FRAMES);
    }
    for l in d.layers.iter_mut().filter(|l| unprinted.contains(&l.name.to_uppercase())) {
        l.plot = false;
    }
}

/// The layouts with something on them: a file may carry an empty one beside the sheet's.
fn drawn(layouts: Vec<Layout>) -> Vec<Layout> {
    layouts.into_iter().filter(|l| l.entities.iter().any(|e| !matches!(e.kind, EntityKind::Viewport(_)))).collect()
}

/// How many millimetres a unit of the drawing's paper is, when it is one a page is measured in.
fn paper_unit(d: &Drawing) -> Option<f64> {
    match d.header.i64("INSUNITS", 0) {
        1 => Some(25.4),
        4 => Some(1.0),
        _ => None,
    }
}

/// The sheet's own page and viewport. Revit leaves every layout on a Letter page, whatever the sheet, so a tab would
/// open on a corner of it: the page is the sheet's own size, the standard one it is within a hundredth of. And a
/// layout has first a viewport that is the sheet itself: without it AutoCAD takes the first of the others for it, and
/// that one shows nothing.
fn page(d: &mut Drawing, l: &mut Layout, unit: Option<f64>) {
    let mut cache = BlockBoundsCache::default();
    let mut b = Bounds2::EMPTY;
    // Not its views, whose frames may reach past the paper.
    for e in l.entities.iter().filter(|e| !matches!(e.kind, EntityKind::Viewport(_))) {
        b = b.union(&entity_bounds_cached(d, e, 0, &mut cache));
    }
    let (c, w, h) = if b.is_empty() { (Vec2::ZERO, 1.0, 1.0) } else { (b.center(), b.width().max(1e-6), b.height().max(1e-6)) };
    let v = Viewport { center: c.to3(0.0), width: w, height: h, view_center: c, view_height: h, id: 1, ..Viewport::default() };
    drop(cache);
    let e = Entity::new(d.new_handle(), EntityKind::Viewport(v));
    l.entities.push_front(e);
    let Some(unit) = unit.filter(|_| !b.is_empty()) else { return };
    // From the paper's corner, where the sheet's border starts, to its far one.
    let (w, h) = (b.max.x.max(w) * unit, b.max.y.max(h) * unit);
    let (short, long) = (w.min(h), w.max(h));
    let near = |a: f64, b: f64| (a - b).abs() <= b * 0.01;
    let paper = PAPER_SIZES.iter().find(|p| near(short, p.width_mm) && near(long, p.height_mm));
    let (short, long) = paper.map_or((short, long), |p| (p.width_mm, p.height_mm));
    l.page = PageSetup {
        paper: paper.map_or_else(|| format!("Sheet ({short:.2} x {long:.2} MM)"), |p| p.name.into()),
        width_mm: short,
        height_mm: long,
        margins_mm: [0.0; 4],
        landscape: w > h,
        paper_mm: unit == 1.0,
        ..PageSetup::default()
    };
    l.limits = Some((Vec2::ZERO, b.max));
    l.view = Some((c, b.height() * 1.05));
}

/// Name a drawing's tabs after its sheet, and put them after the `before` there are.
fn name_tabs(layouts: &mut [Layout], sheet: &str, taken: &mut BTreeSet<String>, before: usize) {
    layouts.sort_by_key(|l| l.tab_order);
    for (i, l) in layouts.iter_mut().enumerate() {
        l.name = free(&tab_name(sheet), taken);
        l.tab_order = u32::try_from(before + i + 1).unwrap_or(u32::MAX);
        l.limits = None;
    }
}

/// A name AutoCAD takes for a layout: without the characters it refuses, 255 at most.
fn tab_name(name: &str) -> String {
    let n: String = name.chars().map(|c| if c.is_control() || "<>/\\\":;?*|,=`".contains(c) { '-' } else { c }).take(200).collect();
    let n = n.trim().to_string();
    if n.is_empty() { "Sheet".into() } else { n }
}

/// `name`, or the first of `name (2)`, `name (3)`… no other has; it is taken from now on.
fn free(name: &str, taken: &mut BTreeSet<String>) -> String {
    let mut out = name.to_string();
    let mut n = 2usize;
    while !taken.insert(out.to_uppercase()) {
        out = format!("{name} ({n})");
        n += 1;
    }
    out
}

/// A round length of about `x` or a little more: 1, 2 or 5 of a power of ten.
fn round_up(x: f64) -> f64 {
    let p = 10f64.powf(x.log10().floor());
    [1.0, 2.0, 5.0, 10.0].into_iter().map(|m| m * p).find(|v| *v >= x).unwrap_or(x)
}

/// How far along X a model of bounds `b` goes to lie past what is there (`at`): a round step, with a gap of a tenth of
/// the wider.
fn past(at: &Bounds2, b: &Bounds2) -> f64 {
    if at.is_empty() || b.is_empty() {
        return 0.0;
    }
    let gap = at.height().max(b.width()).max(b.height()) * 0.1;
    let need = at.max.x + gap - b.min.x;
    let step = round_up((b.width() + gap).max(1e-6) / 20.0);
    (need / step).ceil() * step
}

fn add(d: &mut Drawing, s: Sheet, at: Bounds2, taken: &mut BTreeSet<String>) -> Result<Bounds2, String> {
    let Sheet { name, drawing: mut src } = s;
    src.layouts = drawn(std::mem::take(&mut src.layouts));
    if src.layouts.is_empty() {
        return Err(format!("the drawing of {name} has no sheet in it"));
    }
    let unit = paper_unit(&src);
    let b = src.extents(&Space::Model);
    let dx = past(&at, &b);
    let shift = Mat3::translate(Vec2::new(dx, 0.0));
    let names = styles_and_blocks(d, &mut src);

    // The moved blocks of dimensions: each is the dimension's own picture, drawn where the dimension is.
    let mut moved: BTreeSet<String> = BTreeSet::new();
    let handles: HashMap<Handle, Handle> = src.model.iter().map(|e| (e.handle, d.new_handle())).collect();
    let mut model = Vec::with_capacity(src.model.len());
    for e in src.model.iter() {
        let e = adopt(e, &handles, &names);
        let e = shifted(e, &shift, &mut moved);
        d.ensure_layer(&e.common.layer);
        model.push(e);
    }
    for e in model {
        d.model.push(e);
    }
    for n in moved {
        if let Some(b) = d.blocks.get_mut(&n) {
            let b = Arc::make_mut(b);
            let mut ents = EntityStore::new();
            for e in b.entities.iter() {
                let mut e = (**e).clone();
                e.kind.transform(&shift);
                ents.push(e);
            }
            b.entities = ents;
        }
    }

    let mut layouts = std::mem::take(&mut src.layouts);
    let before = d.layouts.len();
    name_tabs(&mut layouts, &name, taken, before);
    for mut l in layouts {
        let handles: HashMap<Handle, Handle> = l.entities.iter().map(|e| (e.handle, d.new_handle())).collect();
        let mut ents = EntityStore::new();
        for e in l.entities.iter() {
            let mut e = adopt(e, &handles, &names);
            if let EntityKind::Viewport(v) = &mut e.kind
                && v.id != 1
            {
                v.view_center.x += dx; // it looks where its model now is
            }
            d.ensure_layer(&e.common.layer);
            ents.push(e);
        }
        l.entities = ents;
        page(d, &mut l, unit);
        d.layouts.push(l);
    }
    let mut now = at;
    if !b.is_empty() {
        now = now.union(&Bounds2::new(b.min + Vec2::new(dx, 0.0), b.max + Vec2::new(dx, 0.0)));
    }
    Ok(now)
}

/// Moved by `m`; a dimension keeps the block it is drawn by, which goes to `moved` to be moved too.
fn shifted(mut e: Entity, m: &Mat3, moved: &mut BTreeSet<String>) -> Entity {
    let block = match &e.kind {
        EntityKind::Dimension(x) => x.block.clone(),
        _ => None,
    };
    e.kind.transform(m);
    if let (EntityKind::Dimension(x), Some(n)) = (&mut e.kind, block) {
        moved.insert(n.clone());
        x.block = Some(n);
    }
    e
}

/// A copy of an entity for the joined drawing: its new handle, those it names, and its blocks by their names there.
fn adopt(e: &Entity, handles: &HashMap<Handle, Handle>, names: &Names) -> Entity {
    let mut e = e.clone();
    if let Some(h) = handles.get(&e.handle) {
        e.handle = *h;
    }
    match &mut e.kind {
        EntityKind::Insert(i) => {
            if let Some(n) = names.get(&i.block.to_uppercase()) {
                i.block.clone_from(n);
            }
        }
        EntityKind::MLeader(m) => {
            if let Some(b) = &mut m.block
                && let Some(n) = names.get(&b.block.to_uppercase())
            {
                b.block.clone_from(n);
            }
        }
        EntityKind::Dimension(x) => {
            x.assoc.clear();
            if let Some(n) = x.block.as_ref().and_then(|b| names.get(&b.to_uppercase())) {
                x.block = Some(n.clone());
            }
        }
        EntityKind::Hatch(h) => h.loops.iter_mut().for_each(|l| {
            l.sources = l.sources.iter().filter_map(|s| handles.get(s).copied()).collect();
        }),
        EntityKind::Viewport(v) => v.clip = v.clip.and_then(|c| handles.get(&c).copied()),
        _ => {}
    }
    e
}

type Names = BTreeMap<String, String>;

/// `name` as it is in the joined drawing.
fn put(name: &mut String, names: &Names) {
    if let Some(n) = names.get(&name.to_uppercase()) {
        name.clone_from(n);
    }
}

/// Bring in the records of `theirs` that `ours` lacks, one of a name `ours` has for something else under a name of its
/// own: the names that changed, by their old ones in capitals.
fn records<T: Clone + PartialEq>(ours: &mut Vec<T>, theirs: &[T], name: fn(&mut T) -> &mut String) -> Names {
    let named = |t: &T| name(&mut t.clone()).clone();
    let mut have: HashMap<String, usize> = ours.iter().enumerate().map(|(i, o)| (named(o).to_uppercase(), i)).collect();
    let mut out = Names::new();
    for t in theirs {
        let mut t = t.clone();
        let was = name(&mut t).clone();
        let mut n = 1usize;
        loop {
            let up = name(&mut t).to_uppercase();
            match have.get(&up).and_then(|i| ours.get(*i)) {
                None => {
                    have.insert(up, ours.len());
                    ours.push(t.clone());
                    break;
                }
                Some(o) => {
                    let mut same = t.clone();
                    name(&mut same).clone_from(&named(o));
                    if same == *o {
                        break;
                    }
                }
            }
            n += 1;
            *name(&mut t) = format!("{was}_{n}");
        }
        if n > 1 {
            out.insert(was.to_uppercase(), name(&mut t).clone());
        }
    }
    out
}

/// Change every entity of a drawing, its blocks' and layouts' too.
fn each(d: &mut Drawing, f: &dyn Fn(&mut Entity)) {
    let go = |s: &EntityStore| {
        let mut out = EntityStore::new();
        for e in s.iter() {
            let mut e = (**e).clone();
            f(&mut e);
            out.push(e);
        }
        out
    };
    d.model = go(&d.model);
    for b in d.blocks.values_mut() {
        let ents = go(&b.entities);
        Arc::make_mut(b).entities = ents;
    }
    for l in &mut d.layouts {
        l.entities = go(&l.entities);
    }
}

/// Bring in the layers, linetypes, styles and blocks the joined drawing lacks: the blocks' names in it. The names of
/// the others are changed in `src` itself.
fn styles_and_blocks(d: &mut Drawing, src: &mut Drawing) -> Names {
    let texts = records(&mut d.text_styles, &src.text_styles, |t| &mut t.name);
    for x in src.linetypes.iter_mut().flat_map(|l| l.pattern.iter_mut()).filter_map(|x| x.style.as_mut()) {
        put(x, &texts);
    }
    let lines = records(&mut d.linetypes, &src.linetypes, |t| &mut t.name);
    src.layers.iter_mut().for_each(|l| put(&mut l.linetype, &lines));
    // A layer both have is the joined drawing's; what was drawn by the other's look keeps that look as its own.
    let have: HashMap<String, Layer> = d.layers.iter().map(|l| (l.name.to_uppercase(), l.clone())).collect();
    let mut other: HashMap<String, (Layer, Layer)> = HashMap::new();
    for l in &src.layers {
        match have.get(&l.name.to_uppercase()) {
            Some(o) => {
                if !o.linetype.eq_ignore_ascii_case(&l.linetype) || o.color != l.color || o.lineweight != l.lineweight {
                    other.insert(l.name.to_uppercase(), (o.clone(), l.clone()));
                }
            }
            None => d.layers.push(l.clone()),
        }
    }
    src.mleader_styles.iter_mut().for_each(|s| put(&mut s.text_style, &texts));
    let mleaders = records(&mut d.mleader_styles, &src.mleader_styles, |t| &mut t.name);
    src.table_styles.iter_mut().flat_map(|s| s.cell_styles.iter_mut()).for_each(|c| put(&mut c.text_style, &texts));
    let cells = records(&mut d.table_styles, &src.table_styles, |t| &mut t.name);
    src.mline_styles.iter_mut().flat_map(|s| s.elements.iter_mut()).for_each(|e| put(&mut e.linetype, &lines));
    let mlines = records(&mut d.mline_styles, &src.mline_styles, |t| &mut t.name);
    records(&mut d.plot_style_tables, &src.plot_style_tables, |t| &mut t.name);
    each(src, &|e| {
        put(&mut e.common.linetype, &lines);
        if let Some((o, l)) = other.get(&e.common.layer.to_uppercase()) {
            if e.common.linetype.eq_ignore_ascii_case("ByLayer") && !o.linetype.eq_ignore_ascii_case(&l.linetype) {
                e.common.linetype.clone_from(&l.linetype);
            }
            if e.common.color == Color::ByLayer && o.color != l.color {
                e.common.color = l.color;
            }
            if e.common.lineweight == Lineweight::ByLayer && o.lineweight != l.lineweight {
                e.common.lineweight = l.lineweight;
            }
        }
        match &mut e.kind {
            EntityKind::Text(t) => put(&mut t.style, &texts),
            EntityKind::MText(t) => put(&mut t.style, &texts),
            EntityKind::AttDef(a) => put(&mut a.text.style, &texts),
            EntityKind::Insert(i) => i.attribs.iter_mut().for_each(|a| put(&mut a.text.style, &texts)),
            EntityKind::MLeader(m) => {
                put(&mut m.style, &mleaders);
                if let Some(t) = &mut m.text {
                    put(&mut t.style, &texts);
                }
            }
            EntityKind::Table(t) => put(&mut t.style, &cells),
            EntityKind::MLine(m) => put(&mut m.style, &mlines),
            EntityKind::Dimension(x) => {
                if let Some(serde_json::Value::String(s)) = x.overrides.get_mut("textStyle") {
                    put(s, &texts);
                }
            }
            _ => {}
        }
    });
    let names = block_names(d, src);
    // A dimension style names its arrowheads' blocks.
    for s in &mut src.dim_styles {
        put(&mut s.text_style, &texts);
        put(&mut s.arrow_block, &names);
        put(&mut s.leader_arrow_block, &names);
        [&mut s.dim_linetype, &mut s.ext_linetype1, &mut s.ext_linetype2].into_iter().for_each(|l| put(l, &lines));
    }
    let dims = records(&mut d.dim_styles, &src.dim_styles, |t| &mut t.name);
    each(src, &|e| match &mut e.kind {
        EntityKind::Dimension(x) => {
            put(&mut x.style, &dims);
            for k in ["arrowBlock", "leaderArrowBlock"] {
                if let Some(serde_json::Value::String(s)) = x.overrides.get_mut(k) {
                    put(s, &names);
                }
            }
        }
        EntityKind::Leader(l) => put(&mut l.style, &dims),
        EntityKind::Tolerance(t) => put(&mut t.style, &dims),
        _ => {}
    });
    bring(d, src, &names);
    names
}

/// The name each block of `src` has in the joined drawing, by its own in capitals.
fn block_names(d: &Drawing, src: &Drawing) -> Names {
    let ours: HashMap<String, String> = d.blocks.keys().map(|k| (k.to_uppercase(), k.clone())).collect();
    let is_space = |n: &str| n.to_uppercase().starts_with("*MODEL_SPACE") || n.to_uppercase().starts_with("*PAPER_SPACE");
    // A dimension's picture is drawn where the dimension is and moves with it (`add`), whatever its name (Revit's are
    // DIMBLOCK1 and on), so each sheet has its own even where two are alike.
    let stores = std::iter::once(&src.model).chain(src.layouts.iter().map(|l| &l.entities)).chain(src.blocks.values().map(|b| &b.entities));
    let pictures: BTreeSet<String> = stores
        .flat_map(|s| s.iter())
        .filter_map(|e| if let EntityKind::Dimension(x) = &e.kind { x.block.as_ref().map(|b| b.to_uppercase()) } else { None })
        .collect();
    // Which of the names both have draw the same, blocks within them too.
    let mut same: HashMap<String, bool> = HashMap::new();
    for n in src.blocks.keys() {
        alike(d, src, n, &ours, &mut same, 0);
    }
    let mut taken: BTreeSet<String> = ours.keys().cloned().chain(src.blocks.keys().map(|k| k.to_uppercase())).collect();
    let mut names = Names::new();
    let mut next: HashMap<String, usize> = HashMap::new();
    for n in src.blocks.keys() {
        if is_space(n) {
            continue;
        }
        let up = n.to_uppercase();
        match ours.get(&up) {
            Some(o) if same.get(&up).copied().unwrap_or(false) && !pictures.contains(&up) => {
                names.insert(up, o.clone());
                continue;
            }
            Some(_) => {
                let base = if n.starts_with('*') { n.trim_end_matches(|c: char| c.is_ascii_digit()).to_string() } else { format!("{n}_") };
                let k = next.entry(base.to_uppercase()).or_insert(2);
                let fresh = loop {
                    let c = format!("{base}{k}");
                    *k += 1;
                    if taken.insert(c.to_uppercase()) {
                        break c;
                    }
                };
                names.insert(up, fresh);
            }
            None => {
                names.insert(up, n.clone());
            }
        }
    }
    names
}

/// Bring in the blocks of `src` that the joined drawing has none of.
fn bring(d: &mut Drawing, src: &Drawing, names: &Names) {
    for b in src.blocks.values() {
        let Some(name) = names.get(&b.name.to_uppercase()) else { continue };
        if d.blocks.contains_key(name) {
            continue; // the same block
        }
        let mut nb = (**b).clone();
        nb.name.clone_from(name);
        let handles: HashMap<Handle, Handle> = b.entities.iter().map(|e| (e.handle, d.new_handle())).collect();
        nb.entities = EntityStore::new();
        for e in b.entities.iter() {
            let e = adopt(e, &handles, names);
            d.ensure_layer(&e.common.layer);
            nb.entities.push(e);
        }
        d.blocks.insert(name.clone(), Arc::new(nb));
    }
}

/// Whether the block `name` of `src` draws the same as the one of that name in `d`.
fn alike(d: &Drawing, src: &Drawing, name: &str, ours: &HashMap<String, String>, known: &mut HashMap<String, bool>, depth: usize) -> bool {
    let up = name.to_uppercase();
    if let Some(v) = known.get(&up) {
        return *v;
    }
    let (Some(a), Some(b)) = (ours.get(&up).and_then(|n| d.blocks.get(n)), src.blocks.get(name)) else { return false };
    if depth > 64 || a.base != b.base || a.entities.len() != b.entities.len() {
        known.insert(up, false);
        return false;
    }
    known.insert(up.clone(), true); // a block within itself, in a damaged file
    let plain = |e: &Entity| {
        let mut e = e.clone();
        e.handle = Handle(0);
        if let EntityKind::Hatch(h) = &mut e.kind {
            h.loops.iter_mut().for_each(|l| l.sources.clear());
        }

        e
    };
    let v = a.entities.iter().zip(b.entities.iter()).all(|(x, y)| plain(x) == plain(y))
        && b.entities.iter().all(|e| match &e.kind {
            EntityKind::Insert(i) => {
                let n = src.blocks.keys().find(|k| k.eq_ignore_ascii_case(&i.block)).cloned();
                n.is_none_or(|n| alike(d, src, &n, ours, known, depth + 1))
            }
            _ => true,
        });
    known.insert(up, v);
    v
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use cadcraft_doc::{Block, Insert, Line, Text, TextStyle};

    use super::*;

    fn put_in(d: &mut Drawing, kind: EntityKind) -> Entity {
        Entity::new(d.new_handle(), kind)
    }

    fn line(a: (f64, f64), b: (f64, f64)) -> EntityKind {
        EntityKind::Line(Line { a: Vec2::new(a.0, a.1).to3(0.0), b: Vec2::new(b.0, b.1).to3(0.0) })
    }

    /// A sheet as Revit writes one: a plan 100 wide in model space with a door, a layout with a viewport on it and a
    /// text of a numbered style, and an empty second layout.
    fn sheet(door: f64, width: f64) -> Drawing {
        let mut d = Drawing::new_metric();
        d.layouts.clear();
        d.text_styles.push(TextStyle { name: "Arial_1".into(), width_factor: width, ..d.text_styles[0].clone() });
        let mut b = Block::new("Door");
        let e = put_in(&mut d, line((0.0, 0.0), (door, 0.0)));
        b.entities.push(e);
        d.blocks.insert("Door".into(), Arc::new(b));
        let e = put_in(&mut d, line((0.0, 0.0), (100.0, 50.0)));
        d.model.push(e);
        let insert: Insert = serde_json::from_value(serde_json::json!({"block": "Door", "insert": {"x": 10.0, "y": 10.0, "z": 0.0}})).unwrap();
        let e = put_in(&mut d, EntityKind::Insert(insert));
        d.model.push(e);
        let mut l = Layout::new("Layout1", 1);
        let v = Viewport { id: 2, view_center: Vec2::new(50.0, 25.0), view_height: 50.0, width: 20.0, height: 10.0, ..Viewport::default() };
        let e = put_in(&mut d, EntityKind::Viewport(v));
        l.entities.push(e);
        let text: Text = serde_json::from_value(
            serde_json::json!({"insert": {"x": 1.0, "y": 1.0, "z": 0.0}, "height": 2.0, "value": "Rev A", "style": "Arial_1"}),
        )
        .unwrap();
        let e = put_in(&mut d, EntityKind::Text(text));
        l.entities.push(e);
        d.layouts.push(l);
        d.layouts.push(Layout::new("Layout2", 2));
        d
    }

    fn joined(sheets: Vec<(&str, Drawing)>) -> Drawing {
        let d = join(sheets.into_iter().map(|(n, d)| Sheet { name: n.into(), drawing: d }).collect()).unwrap();
        // As it comes back from the file.
        let v = cadcraft_io::Version::for_acadver("AC1032").unwrap();
        let bytes = cadcraft_io::write_with(&d, "a.dwg", &cadcraft_io::SaveOptions { version: Some(v), binary: false }).unwrap();
        crate::read(&bytes, "a.dwg").unwrap()
    }

    fn views(l: &Layout) -> Vec<Viewport> {
        l.entities.iter().filter_map(|e| if let EntityKind::Viewport(v) = &e.kind { Some(v.clone()) } else { None }).filter(|v| v.id != 1).collect()
    }

    /// A room's pale fill: dark in model space, pale in every viewport, whatever was read or written on the way.
    #[test]
    fn a_pale_fill_is_dark_in_the_model_and_pale_on_the_sheets() {
        use cadcraft_render::{Options, build};
        let (white, ground) = (Rgb(255, 255, 255), cadcraft_render::raster::RasterOptions::DARK_BACKGROUND);
        let pale = Rgb(0xfa, 0xef, 0xe4);
        let filled = || {
            let mut d = sheet(9.0, 1.0);
            d.layers.push(Layer { color: Color::Index(3), ..Layer::new("Rooms") });
            let corner = |x: f64, y: f64| serde_json::json!({"p": {"x": x, "y": y}, "bulge": 0.0});
            let square = [corner(20.0, 10.0), corner(40.0, 10.0), corner(40.0, 30.0), corner(20.0, 30.0)];
            let hatch = serde_json::json!({"pattern": "SOLID", "solid": true, "loops": [{"vertices": square, "outer": true}]});
            let mut e = put_in(&mut d, EntityKind::Hatch(serde_json::from_value(hatch).unwrap()));
            (e.common.layer, e.common.color) = ("Rooms".into(), Color::True(pale));
            d.model.push(e);
            d
        };
        let d = joined(vec![("A-101", filled()), ("A-102", filled())]);
        let dark = cadcraft_color::area_rgb(pale, ground);
        let layer = d.layer("Rooms-FAEFE4").unwrap();
        assert_eq!((layer.color, layer.plot), (Color::True(dark), true));
        let fills: Vec<_> = d.model.iter().filter(|e| matches!(e.kind, EntityKind::Hatch(_))).collect();
        assert_eq!(fills.len(), 2);
        assert!(fills.iter().all(|e| e.common.layer == "Rooms-FAEFE4" && e.common.color == Color::ByLayer));
        for l in &d.layouts {
            assert_eq!(views(l)[0].layer_colors, [("Rooms-FAEFE4".to_string(), Color::True(pale))], "{}", l.name);
            let list = build(&d, &Space::Paper(l.name.clone()), &Options::default());
            assert!(list.prims.iter().any(|p| p.area && p.display_rgb(white) == pale), "{}", l.name);
        }
        let model = build(&d, &Space::Model, &Options::default());
        let areas: Vec<_> = model.prims.iter().filter(|p| p.area).collect();
        assert_eq!(areas.len(), 2);
        assert!(areas.iter().all(|p| p.display_rgb(ground) == dark && p.display_rgb(white) == pale));
    }

    /// Two sheets with a dimension alike, its picture of one name as Revit names them: each keeps its own, by its plan.
    #[test]
    fn a_dimension_keeps_its_picture_by_its_own_plan() {
        let dimensioned = || {
            let mut d = sheet(9.0, 1.0);
            let mut b = Block::new("DIMBLOCK1-L4");
            let e = put_in(&mut d, line((0.0, 60.0), (100.0, 60.0)));
            b.entities.push(e);
            d.blocks.insert("DIMBLOCK1-L4".into(), Arc::new(b));
            let p = |x: f64, y: f64| serde_json::json!({"x": x, "y": y, "z": 0.0});
            let dim = serde_json::json!({"kind": serde_json::to_value(cadcraft_doc::DimKind::Aligned).unwrap(), "defpt": p(100.0, 60.0),
                "text_mid": p(50.0, 61.0), "textMid": p(50.0, 61.0), "p14": p(100.0, 0.0), "block": "DIMBLOCK1-L4"});
            let e = put_in(&mut d, EntityKind::Dimension(serde_json::from_value(dim).unwrap()));
            d.model.push(e);
            d
        };
        let d = join(vec![Sheet { name: "A-101".into(), drawing: dimensioned() }, Sheet { name: "A-102".into(), drawing: dimensioned() }]).unwrap();
        let dims: Vec<_> = d.model.iter().filter_map(|e| if let EntityKind::Dimension(x) = &e.kind { Some(x) } else { None }).collect();
        assert_eq!(dims.len(), 2);
        for x in dims {
            let drawn = d.block(x.block.as_ref().unwrap()).unwrap().entities.iter().next().unwrap();
            let EntityKind::Line(l) = &drawn.kind else { panic!("{:?}", drawn.kind) };
            assert!((l.b.x - x.defpt.x).abs() < 1e-9, "the picture at {} for a dimension at {}", l.b.x, x.defpt.x);
        }
    }

    #[test]
    fn a_tab_a_sheet_and_each_viewport_on_its_own_plan() {
        let d = joined(vec![("A-101", sheet(9.0, 1.0)), ("A-102", sheet(9.0, 1.0)), ("A-101", sheet(9.0, 1.0))]);
        let names: Vec<&str> = d.layouts.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["A-101", "A-102", "A-101 (2)"]);
        assert_eq!(d.model.len(), 6);
        let at: Vec<f64> = d.layouts.iter().map(|l| views(l)[0].view_center.x - 50.0).collect();
        assert_eq!(at[0], 0.0);
        assert!(at[1] > 100.0 && at[2] - at[1] > 100.0, "{at:?}");
        // The plan is where its viewport looks, and grids stay in line: nothing moves in Y.
        let starts: Vec<Vec2> = d.model.iter().filter_map(|e| if let EntityKind::Line(l) = &e.kind { Some(l.a.xy()) } else { None }).collect();
        assert_eq!(starts, at.iter().map(|x| Vec2::new(*x, 0.0)).collect::<Vec<_>>());
    }

    #[test]
    fn what_is_the_same_is_one_and_what_differs_keeps_its_own() {
        let d = joined(vec![("1", sheet(9.0, 1.0)), ("2", sheet(9.0, 1.0)), ("3", sheet(12.0, 0.8))]);
        assert_eq!(d.blocks.keys().filter(|k| k.starts_with("Door")).count(), 2);
        let widths: Vec<f64> = d
            .layouts
            .iter()
            .flat_map(|l| l.entities.iter())
            .filter_map(|e| if let EntityKind::Text(t) = &e.kind { Some(t.style.clone()) } else { None })
            .map(|s| d.text_styles.iter().find(|x| x.name == s).unwrap().width_factor)
            .collect();
        assert_eq!(widths, [1.0, 1.0, 0.8]);
        let doors: Vec<f64> =
            d.model.iter().filter_map(|e| if let EntityKind::Insert(i) = &e.kind { Some(d.extents_of(&i.block)) } else { None }).collect();
        assert_eq!(doors, [9.0, 9.0, 12.0]);
    }

    trait DoorWidth {
        fn extents_of(&self, block: &str) -> f64;
    }
    impl DoorWidth for Drawing {
        fn extents_of(&self, block: &str) -> f64 {
            let b = &self.blocks[block];
            let EntityKind::Line(l) = &b.entities.iter().next().unwrap().kind else { panic!("a line") };
            l.b.x
        }
    }

    #[test]
    fn a_tab_is_on_a_page_of_its_sheets_size() {
        let mut a1 = sheet(9.0, 1.0);
        a1.header.set_i64("INSUNITS", 4);
        let e = put_in(&mut a1, line((0.0, 0.0), (841.0, 594.0)));
        a1.layouts[0].entities.push(e);
        let mut odd = sheet(9.0, 1.0);
        odd.header.set_i64("INSUNITS", 4);
        let e = put_in(&mut odd, line((0.0, 0.0), (500.0, 900.0)));
        odd.layouts[0].entities.push(e);
        let d = joined(vec![("1", a1), ("2", odd)]);
        let p: Vec<_> = d.layouts.iter().map(|l| (l.page.width_mm, l.page.height_mm, l.page.landscape)).collect();
        assert_eq!(p, [(594.0, 841.0, true), (500.0, 900.0, false)]);
        assert!(d.layouts[0].page.paper.contains("A1"), "{}", d.layouts[0].page.paper);
    }

    #[test]
    fn a_viewports_frame_does_not_print_and_all_else_does() {
        // One sheet's viewport is on a layer of its own, the other's on the text's.
        let on = |frame: &str, text: &str| {
            let mut d = sheet(9.0, 1.0);
            let mut ents = EntityStore::new();
            for e in d.layouts[0].entities.iter() {
                let mut e = (**e).clone();
                e.common.layer = if matches!(e.kind, EntityKind::Viewport(_)) { frame } else { text }.into();
                ents.push(e);
            }
            d.layouts[0].entities = ents;
            d.ensure_layer(frame);
            d.ensure_layer(text);
            d
        };
        let d = joined(vec![("1", on("A-VIEW", "A-TEXT")), ("2", on("A-TEXT", "A-TEXT")), ("3", on("0", "A-TEXT"))]);
        let layers: Vec<&str> = d
            .layouts
            .iter()
            .flat_map(|l| l.entities.iter())
            .filter(|e| matches!(&e.kind, EntityKind::Viewport(v) if v.id != 1))
            .map(|e| e.common.layer.as_str())
            .collect();
        assert_eq!(layers, ["A-VIEW", FRAMES, FRAMES]);
        let prints = |n: &str| d.layers.iter().find(|l| l.name == n).unwrap().plot;
        assert!(!prints("A-VIEW") && !prints(FRAMES) && prints("A-TEXT") && prints("0"));
    }

    #[test]
    fn a_drawing_with_no_sheet_is_refused_by_its_name() {
        let e = join(vec![Sheet { name: "A-9".into(), drawing: Drawing::new_metric() }]).unwrap_err();
        assert!(e.contains("A-9"), "{e}");
    }
}
