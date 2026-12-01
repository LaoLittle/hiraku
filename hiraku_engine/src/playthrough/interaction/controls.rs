use crate::{state::StoredValue, texture::TextureCatalog, ui::{InputKind, InputNode, ScreenNode, ScreenTexture, UiCallback}};
use hiraku_script::Value;

pub(super) struct Control<'a> {
    pub label: String,
    /// Artwork inside the hit target, not the separate selected-item preview.
    pub artwork: Option<&'a ScreenTexture>,
    pub click: Option<&'a UiCallback>,
    pub press: Option<&'a UiCallback>,
    pub value: Option<&'a StoredValue>,
}

// Read the materialized tree, not the HKS source. Materialization has already
// evaluated visibility and enabled expressions with the current local state.
pub(super) fn collect<'a>(nodes: &'a [ScreenNode], textures: &TextureCatalog, out: &mut Vec<Control<'a>>) {
    for node in nodes {
        match node {
            ScreenNode::Row(c) | ScreenNode::Column(c) if !c.layout.hidden => {
                let start = out.len();
                collect(&c.children, textures, out);
                // Some dialogs draw the answer caption alongside, rather than
                // inside, the hit target. Associate it only when unambiguous.
                if out.len() == start + 1 && c.children.iter().any(|n| matches!(n, ScreenNode::Button(_) | ScreenNode::ImageButton(_))) {
                    for child in &c.children {
                        if let ScreenNode::Text(t) = child && !t.layout.hidden
                            && let Ok(doc) = hiraku_text::parse(&t.text) {
                            out[start].label.push_str(" / ");
                            out[start].label.push_str(&doc.text);
                        }
                    }
                }
            }
            ScreenNode::Scrollable(c) if !c.layout.hidden => collect(&c.children, textures, out),
            ScreenNode::Button(b) if b.enabled && !b.layout.hidden => {
                let mut words = Vec::new();
                if !b.text.is_empty() && let Ok(doc) = hiraku_text::parse(&b.text) { words.push(doc.text); }
                let mut artwork = None;
                describe(&b.children, textures, &mut words, &mut artwork);
                add(out, words, artwork, b.on_click.as_ref(), b.layout.on_pressed_change.as_deref(), b.value.as_ref());
            }
            ScreenNode::ImageButton(b) if b.enabled && !b.layout.hidden => {
                add(out, vec![b.texture.path.clone()], Some(&b.texture), b.on_click.as_ref(), b.layout.on_pressed_change.as_deref(), b.value.as_ref());
            }
            _ => {}
        }
    }
}

/// Only planned gestures inspect sliders. The adaptive route's button list and
/// indices must not change when a slider is present.
pub(super) fn slider_match<'a>(nodes: &'a [ScreenNode], textures: &TextureCatalog, target: &str, occurrence: usize) -> (Option<&'a InputNode>, usize) {
    fn visit<'a>(nodes: &'a [ScreenNode], found: &mut impl FnMut(&'a InputNode, &ScreenTexture)) {
        for node in nodes {
            match node {
                ScreenNode::Row(n) | ScreenNode::Column(n) if !n.layout.hidden => visit(&n.children, found),
                ScreenNode::Scrollable(n) if !n.layout.hidden => visit(&n.children, found),
                ScreenNode::Button(n) if n.enabled && !n.layout.hidden => visit(&n.children, found),
                ScreenNode::Input(n) if n.enabled && !n.layout.hidden && matches!(n.kind, InputKind::Slider { .. }) => {
                    if let Some((Some(track), _, _)) = &n.slider_skin { found(n, track); }
                }
                _ => {}
            }
        }
    }
    let Some(def) = textures.resolve(target) else { return (None, 0) };
    let (mut selected, mut count) = (None, 0);
    visit(nodes, &mut |node, track| {
        if track.path == def.path && track.rect == def.rect {
            if count == occurrence { selected = Some(node); }
            count += 1;
        }
    });
    (selected, count)
}

pub(super) fn slider_value(kind: &InputKind, position: f64) -> Result<f64, &'static str> {
    if !(0.0..=1.0).contains(&position) { return Err("slider position must be in [0, 1]"); }
    let &InputKind::Slider { min, max, .. } = kind else { return Err("not a slider") };
    Ok((min + (max - min) * position).clamp(min, max))
}

#[cfg(test)]
mod tests {
    use super::{InputKind, slider_value};

    #[test]
    fn slider_proposals_follow_authored_ranges_in_both_orientations() {
        for vertical in [false, true] {
            let kind = InputKind::Slider { min: -4.0, max: 12.0, vertical };
            for (position, expected) in [(0.0, -4.0), (0.375, 2.0), (1.0, 12.0)] {
                assert_eq!(slider_value(&kind, position), Ok(expected));
            }
            for position in [-0.01, 1.01, f64::NAN] {
                assert!(slider_value(&kind, position).is_err());
            }
        }
    }
}

pub(super) fn visible_text(nodes: &[ScreenNode], expected: &str) -> bool {
    let matches = |source: &str| hiraku_text::parse(source).is_ok_and(|doc| doc.text == expected);
    nodes.iter().any(|n| match n {
        ScreenNode::Text(t) => !t.layout.hidden && matches(&t.text),
        ScreenNode::Button(b) => !b.layout.hidden && (matches(&b.text) || visible_text(&b.children, expected)),
        ScreenNode::Row(c) | ScreenNode::Column(c) => !c.layout.hidden && visible_text(&c.children, expected),
        ScreenNode::Scrollable(c) => !c.layout.hidden && visible_text(&c.children, expected),
        _ => false,
    })
}

pub(super) fn visible_image(nodes: &[ScreenNode], textures: &TextureCatalog, expected: &str) -> bool {
    nodes.iter().any(|node| match node {
        ScreenNode::Image(n) => !n.layout.hidden && matches_art(&n.texture, textures, expected),
        ScreenNode::ImageButton(n) => !n.layout.hidden && matches_art(&n.texture, textures, expected),
        ScreenNode::Button(n) => !n.layout.hidden && visible_image(&n.children, textures, expected),
        ScreenNode::Row(n) | ScreenNode::Column(n) => !n.layout.hidden && visible_image(&n.children, textures, expected),
        ScreenNode::Scrollable(n) => !n.layout.hidden && visible_image(&n.children, textures, expected),
        _ => false,
    })
}

pub(super) fn interactive_dependencies(screen: &crate::ui::ScreenSpec) -> std::collections::BTreeSet<String> {
    use std::collections::BTreeSet;
    type Names = BTreeSet<String>;
    fn add(names: &mut Names, binding: Option<&crate::ui::PropertyComputation>) {
        if let Some(binding) = binding { names.extend(binding.dependencies.iter().cloned()); }
    }
    fn visit(names: &mut Names, nodes: &[ScreenNode]) {
        for node in nodes {
            let layout = match node {
                ScreenNode::Row(c) | ScreenNode::Column(c) => { visit(names, &c.children); &c.layout }
                ScreenNode::Scrollable(c) => { visit(names, &c.children); &c.layout }
                ScreenNode::Button(b) => { add(names, b.reactive_enabled.as_ref()); &b.layout }
                ScreenNode::ImageButton(b) => { add(names, b.reactive_enabled.as_ref()); &b.layout }
                _ => continue,
            };
            add(names, layout.reactive_visibility.as_ref());
        }
    }
    let mut names = screen.composition.as_ref().map(|c| c.document.plan.structural_globals.clone()).unwrap_or_default();
    add(&mut names, screen.layout.reactive_visibility.as_ref());
    visit(&mut names, &screen.children);
    names
}

fn add<'a>(out: &mut Vec<Control<'a>>, mut words: Vec<String>, artwork: Option<&'a ScreenTexture>, click: Option<&'a UiCallback>, press: Option<&'a UiCallback>, value: Option<&'a StoredValue>) {
    if click.is_none() && press.is_none() && value.is_none() { return; }
    if let Some(StoredValue::String(s)) = value { words.insert(0, s.clone()); }
    if let Some(StoredValue::Int(i)) = value { words.push(i.to_string()); }
    // Thumbnail-only controls may share the same atlas page. A captured item
    // ID disambiguates them without executing a speculative callback.
    if let Some(Value::Closure { captures, .. }) = click.map(|cb| cb.callable.as_ref()) {
        for cap in captures {
            match cap {
                Value::String(s) if !s.is_empty() && s.len() <= 128 => words.push(s.clone()),
                Value::Map(m) => for name in ["label", "link", "result"] {
                    if let Some(Value::String(s)) = m.get(name) { words.push(s.clone()); }
                },
                _ => {}
            }
        }
    }
    out.push(Control { label: words.join(" / "), artwork, click, press, value });
}

pub(super) fn matches_art(t: &ScreenTexture, textures: &TextureCatalog, id: &str) -> bool {
    textures.resolve(id).is_some_and(|def| t.path == def.path && t.rect == def.rect)
}

fn describe_art<'a>(t: &'a ScreenTexture, flipped: bool, textures: &TextureCatalog, artwork: &mut Option<&'a ScreenTexture>) -> &'a str {
    if ["ui/book/presentbuttonbody/zhhans", "ui/book/presentbuttonbody/zhhant"].into_iter().any(|id| matches_art(t, textures, id)) { "@submit" }
    else if matches_art(t, textures, "ui/imported/arrow/left") { if flipped { "@next-page" } else { "@previous-page" } }
    else if matches_art(t, textures, "ui/imported/closebutton/default") { "@close" }
    else {
        artwork.get_or_insert(t);
        t.path.rsplit('/').next().unwrap_or(&t.path)
    }
}

fn describe<'a>(nodes: &'a [ScreenNode], textures: &TextureCatalog, words: &mut Vec<String>, artwork: &mut Option<&'a ScreenTexture>) {
    for node in nodes {
        match node {
            ScreenNode::Row(c) | ScreenNode::Column(c) if !c.layout.hidden => describe(&c.children, textures, words, artwork),
            ScreenNode::Text(t) if !t.layout.hidden => {
                if let Ok(doc) = hiraku_text::parse(&t.text) { words.push(doc.text); }
            }
            ScreenNode::Image(i) if !i.layout.hidden => {
                words.push(describe_art(&i.texture, i.layout.flip_x, textures, artwork).to_owned());
            }
            _ => {}
        }
    }
}
