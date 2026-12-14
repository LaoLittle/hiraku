//! Structured AST model and lossless span-based editor for Hiraku UI component documents (`ui/*.hks`).
//!
//! Parses any UI `.hks` file via `hiraku_script::parse_program`, extracts its visual widget
//! hierarchy (`canvas`, `column`, `row`, `image`, `text`, `button`, `choiceOptions`, `slider`,
//! `toggle`, `textInput`, `scroll`, and common helper patterns such as `art(asset, x, y, w, h)`),
//! resolves logical canvas rectangles for both `.abs(x, y)` and `.rel(px, py)` coordinates, and
//! applies lossless span edits back to the HKS source while preserving surrounding helpers,
//! imports, shaders, comments, and reactive bindings.

use std::ops::Range;

use hiraku_script::{
    Span,
    ast::{Block, Expr, ExprKind, Stmt},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiWidgetKind {
    Canvas,
    Column,
    Row,
    Image,
    Text,
    Button,
    ChoiceOptions,
    Slider,
    Toggle,
    TextInput,
    Scroll,
    Custom,
}

impl UiWidgetKind {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Canvas => "Canvas",
            Self::Column => "Column",
            Self::Row => "Row",
            Self::Image => "Image",
            Self::Text => "Text",
            Self::Button => "Button",
            Self::ChoiceOptions => "ChoiceOptions",
            Self::Slider => "Slider",
            Self::Toggle => "Toggle",
            Self::TextInput => "TextInput",
            Self::Scroll => "Scroll",
            Self::Custom => "Widget",
        }
    }

    pub fn is_container(self) -> bool {
        matches!(
            self,
            Self::Canvas | Self::Column | Self::Row | Self::Button | Self::ChoiceOptions | Self::Scroll
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiCoordUnit {
    Abs,
    Rel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiInsertWidgetKind {
    Image,
    Text,
    Button,
    ImageButton,
    Column,
    Row,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiScreenTemplate {
    Dialogue,
    Choice,
    Title,
    Menu,
    Save,
    Load,
    History,
    Settings,
    Overlay,
}

impl UiScreenTemplate {
    pub fn default_path(self) -> &'static str {
        match self {
            Self::Dialogue => "ui/dialogue.hks",
            Self::Choice => "ui/choice.hks",
            Self::Title => "ui/title.hks",
            Self::Menu => "ui/menu.hks",
            Self::Save => "ui/save.hks",
            Self::Load => "ui/load.hks",
            Self::History => "ui/history.hks",
            Self::Settings => "ui/settings.hks",
            Self::Overlay => "ui/overlay.hks",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Dialogue => "Dialogue",
            Self::Choice => "Choice",
            Self::Title => "Title",
            Self::Menu => "Menu",
            Self::Save => "Save",
            Self::Load => "Load",
            Self::History => "History",
            Self::Settings => "Settings",
            Self::Overlay => "Overlay",
        }
    }
}

#[derive(Clone, Debug)]
pub struct UiPairProp {
    pub unit: UiCoordUnit,
    pub a: f32,
    pub b: f32,
    /// Span of the modifier call (e.g. `.at(.abs(x, y))` or the helper argument span).
    pub call_span: Range<usize>,
    /// Span of the inner argument expression (e.g. `.abs(x, y)`).
    pub arg_span: Range<usize>,
}

#[derive(Clone, Debug)]
pub struct UiColorProp {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
    pub call_span: Range<usize>,
}

#[derive(Clone, Debug)]
pub struct UiScalarProp {
    pub value: f32,
    pub call_span: Range<usize>,
}

#[derive(Clone, Debug)]
pub struct UiExprProp {
    pub raw: String,
    pub literal: Option<String>,
    pub call_span: Range<usize>,
    pub arg_span: Range<usize>,
}

#[derive(Clone, Debug)]
pub struct UiHelperArtSpans {
    pub asset_span: Range<usize>,
    pub x_span: Range<usize>,
    pub y_span: Range<usize>,
    pub w_span: Range<usize>,
    pub h_span: Range<usize>,
}

#[derive(Clone, Debug)]
pub struct UiWidgetNode {
    pub id: usize,
    pub parent_id: Option<usize>,
    pub depth: usize,
    pub kind: UiWidgetKind,
    pub callee_name: String,
    pub label: String,
    /// Full span of this widget statement/expression in the source file.
    pub expr_span: Range<usize>,
    /// Trailing `{ ... }` block span if this widget is a container.
    pub block_span: Option<Range<usize>>,
    /// Primary content argument (asset ID for `image`/`art`, text expression for `text`, return value for `button`).
    pub content_raw: Option<String>,
    pub content_literal: Option<String>,
    pub content_span: Option<Range<usize>>,
    pub position: Option<UiPairProp>,
    pub size: Option<UiPairProp>,
    pub font_size: Option<UiScalarProp>,
    pub color: Option<UiColorProp>,
    pub overlay_color: Option<UiColorProp>,
    pub visible: Option<UiExprProp>,
    pub button_image: Option<UiExprProp>,
    pub hovered_button_image: Option<UiExprProp>,
    pub background_image: Option<UiExprProp>,
    pub gap: f32,
    pub on_click_raw: Option<String>,
    pub on_click_span: Option<Range<usize>>,
    pub on_click_call_span: Option<Range<usize>>,
    pub helper_art: Option<UiHelperArtSpans>,
    /// Resolved logical canvas rectangle `[x, y, width, height]` in project canvas coordinates.
    pub resolved_rect: [f32; 4],
    pub children: Vec<usize>,
}

#[derive(Clone, Debug, Default)]
pub struct UiDocumentModel {
    pub nodes: Vec<UiWidgetNode>,
    pub root_ids: Vec<usize>,
    pub parse_error: Option<String>,
}

impl UiDocumentModel {
    pub fn node(&self, id: usize) -> Option<&UiWidgetNode> {
        self.nodes.get(id)
    }

    pub fn root_container_id(&self) -> Option<usize> {
        self.root_ids
            .iter()
            .copied()
            .find(|&id| self.nodes.get(id).is_some_and(|n| n.kind.is_container()))
            .or_else(|| self.nodes.iter().find(|n| n.kind.is_container()).map(|n| n.id))
    }

    /// Coordinate-space reference rectangle for a widget's `.at(...)` / `.size(...)` modifiers.
    /// Transparent wrapper buttons without explicit `.at`/`.size` pass through their enclosing
    /// sized container's bounds (e.g. `button { image(...).at(.rel(x, y)) }`).
    pub fn coord_reference_rect(&self, node_id: usize, canvas_size: (u32, u32)) -> [f32; 4] {
        let mut cur = self.nodes.get(node_id).and_then(|n| n.parent_id);
        while let Some(pid) = cur {
            let Some(p) = self.nodes.get(pid) else {
                break;
            };
            let is_transparent_wrapper =
                p.kind == UiWidgetKind::Button && p.position.is_none() && p.size.is_none();
            if !is_transparent_wrapper {
                return p.resolved_rect;
            }
            cur = p.parent_id;
        }
        [0.0, 0.0, canvas_size.0.max(1) as f32, canvas_size.1.max(1) as f32]
    }
}

/// Parse a `.ui.hks` file into a visual widget hierarchy with resolved logical canvas rectangles.
pub fn parse_ui_document(source: &str, canvas_size: (u32, u32)) -> UiDocumentModel {
    let cw = canvas_size.0.max(1) as f32;
    let ch = canvas_size.1.max(1) as f32;
    let parsed = match hiraku_script::parse_program(source) {
        Ok(p) => p,
        Err(errs) => {
            let msg = errs
                .first()
                .map(|e| format!("{e:?}"))
                .unwrap_or_else(|| "UI parse error".to_string());
            return UiDocumentModel {
                nodes: Vec::new(),
                root_ids: Vec::new(),
                parse_error: Some(msg),
            };
        }
    };

    let mut ctx = ParseCtx {
        source,
        cw,
        ch,
        nodes: Vec::new(),
        root_ids: Vec::new(),
    };

    // Locate the exported `global fn ... -> UiNode` component function if present;
    // otherwise walk top-level statements.
    let mut found_entry = false;
    for stmt in &parsed.statements {
        if let Stmt::Function {
            exported: true,
            return_type: Some(ret),
            body,
            ..
        } = stmt
            && hiraku_ui::is_ui_node_type(ret)
        {
            found_entry = true;
            ctx.walk_block(body, None, 0, [0.0, 0.0, cw, ch]);
            break;
        }
    }
    if !found_entry {
        for stmt in &parsed.statements {
            ctx.walk_stmt(stmt, None, 0, [0.0, 0.0, cw, ch]);
        }
    }

    UiDocumentModel {
        nodes: ctx.nodes,
        root_ids: ctx.root_ids,
        parse_error: None,
    }
}

struct ParseCtx<'a> {
    source: &'a str,
    cw: f32,
    ch: f32,
    nodes: Vec<UiWidgetNode>,
    root_ids: Vec<usize>,
}

impl<'a> ParseCtx<'a> {
    fn slice(&self, span: Span) -> &'a str {
        self.source.get(span.range()).unwrap_or("")
    }

    fn walk_block(&mut self, block: &'a Block, parent: Option<usize>, depth: usize, parent_rect: [f32; 4]) {
        for stmt in &block.statements {
            self.walk_stmt(stmt, parent, depth, parent_rect);
        }
    }

    fn walk_stmt(&mut self, stmt: &'a Stmt, parent: Option<usize>, depth: usize, parent_rect: [f32; 4]) {
        match stmt {
            Stmt::Expr(expr) => {
                self.walk_expr(expr, parent, depth, parent_rect);
            }
            Stmt::Let { value, .. } => {
                self.walk_expr(value, parent, depth, parent_rect);
            }
            Stmt::Return { value: Some(expr), .. } => {
                self.walk_expr(expr, parent, depth, parent_rect);
            }
            Stmt::If {
                then_block,
                else_block,
                ..
            } => {
                self.walk_block(then_block, parent, depth, parent_rect);
                if let Some(eb) = else_block {
                    self.walk_block(eb, parent, depth, parent_rect);
                }
            }
            _ => {}
        }
    }

    fn walk_expr(&mut self, expr: &'a Expr, parent: Option<usize>, depth: usize, parent_rect: [f32; 4]) {
        if let Some(chain) = unwrap_widget_chain(expr) {
            // Special wrapper calls like `advController(canvas { ... })` or `languageFont(text(...))`
            if is_passthrough_wrapper(&chain.callee_name) && chain.root_args.len() == 1 {
                // Attach outer modifiers from wrapper onto inner widget if inner is a widget!
                let inner_expr = &chain.root_args[0].value;
                if let Some(mut inner_chain) = unwrap_widget_chain(inner_expr) {
                    inner_chain.outer_span = expr.span;
                    inner_chain.modifiers.extend(chain.modifiers);
                    self.emit_widget_chain(inner_chain, parent, depth, parent_rect);
                    return;
                }
                self.walk_expr(inner_expr, parent, depth, parent_rect);
                return;
            }

            if is_recognized_widget(&chain.callee_name) {
                self.emit_widget_chain(chain, parent, depth, parent_rect);
                return;
            }

            // Recurse into trailing block / arguments of unknown wrapper calls (e.g. custom helpers)
            if let Some(tb) = chain.trailing_block {
                self.walk_block(tb, parent, depth, parent_rect);
            }
            for arg in chain.root_args {
                self.walk_expr(&arg.value, parent, depth, parent_rect);
            }
            return;
        }

        match &expr.kind {
            ExprKind::Block(b) => self.walk_block(b, parent, depth, parent_rect),
            ExprKind::Lambda { body, .. } => self.walk_block(body, parent, depth, parent_rect),
            _ => {}
        }
    }

    fn emit_widget_chain(
        &mut self,
        chain: WidgetChain<'a>,
        parent: Option<usize>,
        depth: usize,
        parent_rect: [f32; 4],
    ) {
        let kind = match chain.callee_name.as_str() {
            "canvas" | "screen" => UiWidgetKind::Canvas,
            "column" => UiWidgetKind::Column,
            "row" => UiWidgetKind::Row,
            "image" | "art" => UiWidgetKind::Image,
            "text" => UiWidgetKind::Text,
            "button" => UiWidgetKind::Button,
            "choiceOptions" => UiWidgetKind::ChoiceOptions,
            "slider" => UiWidgetKind::Slider,
            "toggle" => UiWidgetKind::Toggle,
            "textInput" => UiWidgetKind::TextInput,
            "scroll" => UiWidgetKind::Scroll,
            _ => UiWidgetKind::Custom,
        };

        let mut position: Option<UiPairProp> = None;
        let mut size: Option<UiPairProp> = None;
        let mut font_size: Option<UiScalarProp> = None;
        let mut color: Option<UiColorProp> = None;
        let mut overlay_color: Option<UiColorProp> = None;
        let mut visible: Option<UiExprProp> = None;
        let mut button_image: Option<UiExprProp> = None;
        let mut hovered_button_image: Option<UiExprProp> = None;
        let mut background_image: Option<UiExprProp> = None;
        let mut gap: f32 = 0.0;
        let mut on_click_raw: Option<String> = None;
        let mut on_click_span: Option<Range<usize>> = None;
        let mut on_click_call_span: Option<Range<usize>> = None;
        let mut helper_art: Option<UiHelperArtSpans> = None;

        let mut content_raw: Option<String> = None;
        let mut content_literal: Option<String> = None;
        let mut content_span: Option<Range<usize>> = None;

        // Helper pattern: `art("asset/id", x, y, w, h)`
        if chain.callee_name == "art" && chain.root_args.len() >= 5 {
            let a0 = &chain.root_args[0].value;
            content_raw = Some(self.slice(a0.span).trim().to_string());
            content_literal = extract_string_literal(a0);
            content_span = Some(a0.span.range());
            let x = eval_f32(&chain.root_args[1].value).unwrap_or(0.0);
            let y = eval_f32(&chain.root_args[2].value).unwrap_or(0.0);
            let w = eval_f32(&chain.root_args[3].value).unwrap_or(200.0);
            let h = eval_f32(&chain.root_args[4].value).unwrap_or(100.0);
            position = Some(UiPairProp {
                unit: UiCoordUnit::Abs,
                a: x,
                b: y,
                call_span: chain.root_args[1].span.start..chain.root_args[2].span.end,
                arg_span: chain.root_args[1].span.start..chain.root_args[2].span.end,
            });
            size = Some(UiPairProp {
                unit: UiCoordUnit::Abs,
                a: w,
                b: h,
                call_span: chain.root_args[3].span.start..chain.root_args[4].span.end,
                arg_span: chain.root_args[3].span.start..chain.root_args[4].span.end,
            });
            helper_art = Some(UiHelperArtSpans {
                asset_span: a0.span.range(),
                x_span: chain.root_args[1].span.range(),
                y_span: chain.root_args[2].span.range(),
                w_span: chain.root_args[3].span.range(),
                h_span: chain.root_args[4].span.range(),
            });
        } else if let Some(first_arg) = chain.root_args.first() {
            content_raw = Some(self.slice(first_arg.value.span).trim().to_string());
            content_literal = extract_string_literal(&first_arg.value);
            content_span = Some(first_arg.value.span.range());
        }

        for m in &chain.modifiers {
            let call_span = m.dot_span.start..m.call_span.end;
            match m.name.as_str() {
                "at" if !m.args.is_empty() => {
                    if let Some((unit, a, b)) = parse_coord_expr(&m.args[0].value) {
                        position = Some(UiPairProp {
                            unit,
                            a,
                            b,
                            call_span,
                            arg_span: m.args[0].value.span.range(),
                        });
                    }
                }
                "size" if !m.args.is_empty() => {
                    if let Some((unit, a, b)) = parse_coord_expr(&m.args[0].value) {
                        size = Some(UiPairProp {
                            unit,
                            a,
                            b,
                            call_span,
                            arg_span: m.args[0].value.span.range(),
                        });
                    }
                }
                "fontSize" if !m.args.is_empty() => {
                    if let Some(v) = eval_f32(&m.args[0].value) {
                        font_size = Some(UiScalarProp {
                            value: v,
                            call_span,
                        });
                    }
                }
                "color" if m.args.len() >= 3 => {
                    let r = eval_f32(&m.args[0].value).unwrap_or(1.0);
                    let g = eval_f32(&m.args[1].value).unwrap_or(1.0);
                    let b = eval_f32(&m.args[2].value).unwrap_or(1.0);
                    let a = m.args.get(3).and_then(|x| eval_f32(&x.value)).unwrap_or(1.0);
                    color = Some(UiColorProp { r, g, b, a, call_span });
                }
                "overlay" if m.args.len() >= 3 => {
                    let r = eval_f32(&m.args[0].value).unwrap_or(0.0);
                    let g = eval_f32(&m.args[1].value).unwrap_or(0.0);
                    let b = eval_f32(&m.args[2].value).unwrap_or(0.0);
                    let a = m.args.get(3).and_then(|x| eval_f32(&x.value)).unwrap_or(0.5);
                    overlay_color = Some(UiColorProp { r, g, b, a, call_span });
                }
                "visible" if !m.args.is_empty() => {
                    let arg = &m.args[0].value;
                    visible = Some(UiExprProp {
                        raw: self.slice(arg.span).trim().to_string(),
                        literal: extract_string_literal(arg),
                        call_span,
                        arg_span: arg.span.range(),
                    });
                }
                "buttonImage" if !m.args.is_empty() => {
                    let arg = &m.args[0].value;
                    button_image = Some(UiExprProp {
                        raw: self.slice(arg.span).trim().to_string(),
                        literal: extract_string_literal(arg),
                        call_span,
                        arg_span: arg.span.range(),
                    });
                }
                "hoveredButtonImage" if !m.args.is_empty() => {
                    let arg = &m.args[0].value;
                    hovered_button_image = Some(UiExprProp {
                        raw: self.slice(arg.span).trim().to_string(),
                        literal: extract_string_literal(arg),
                        call_span,
                        arg_span: arg.span.range(),
                    });
                }
                "background" if !m.args.is_empty() => {
                    let arg = &m.args[0].value;
                    background_image = Some(UiExprProp {
                        raw: self.slice(arg.span).trim().to_string(),
                        literal: extract_string_literal(arg),
                        call_span,
                        arg_span: arg.span.range(),
                    });
                }
                "gap" if !m.args.is_empty() => {
                    if let Some(g) = eval_f32(&m.args[0].value) {
                        gap = g.max(0.0);
                    }
                }
                "onClick" => {
                    if let Some(tb) = m.trailing_block {
                        let raw_block = self.slice(tb.span).trim();
                        let inner = raw_block
                            .strip_prefix('{')
                            .and_then(|s| s.strip_suffix('}'))
                            .unwrap_or(raw_block)
                            .trim();
                        on_click_raw = Some(inner.to_string());
                        on_click_span = Some(tb.span.range());
                        on_click_call_span = Some(call_span);
                    }
                }
                _ => {}
            }
        }

        // Compute logical canvas rectangle `[x, y, w, h]`.
        let (lx, ly) = match &position {
            Some(p) => match p.unit {
                UiCoordUnit::Abs => (parent_rect[0] + p.a, parent_rect[1] + p.b),
                UiCoordUnit::Rel => (
                    parent_rect[0] + parent_rect[2] * (p.a / 100.0),
                    parent_rect[1] + parent_rect[3] * (p.b / 100.0),
                ),
            },
            None => (parent_rect[0], parent_rect[1]),
        };
        let (lw, lh) = match &size {
            Some(s) => match s.unit {
                UiCoordUnit::Abs => (s.a.max(8.0), s.b.max(8.0)),
                UiCoordUnit::Rel => (
                    (parent_rect[2] * (s.a / 100.0)).max(8.0),
                    (parent_rect[3] * (s.b / 100.0)).max(8.0),
                ),
            },
            None => match kind {
                UiWidgetKind::Canvas => (self.cw, self.ch),
                UiWidgetKind::Column | UiWidgetKind::Row | UiWidgetKind::Scroll => {
                    (parent_rect[2], parent_rect[3])
                }
                UiWidgetKind::Text => {
                    let fs = font_size.as_ref().map_or(36.0, |f| f.value);
                    ((parent_rect[2] * 0.6).clamp(180.0, self.cw), (fs * 1.5).max(36.0))
                }
                UiWidgetKind::Button => (280.0, 84.0),
                UiWidgetKind::Image => (240.0, 160.0),
                _ => (320.0, 80.0),
            },
        };
        let resolved_rect = [lx, ly, lw, lh];

        let has_position = position.is_some();
        let has_size = size.is_some();
        let label = build_widget_label(kind, content_literal.as_deref(), content_raw.as_deref());
        let id = self.nodes.len();
        self.nodes.push(UiWidgetNode {
            id,
            parent_id: parent,
            depth,
            kind,
            callee_name: chain.callee_name,
            label,
            expr_span: chain.outer_span.range(),
            block_span: chain.trailing_block.map(|b| b.span.range()),
            content_raw,
            content_literal,
            content_span,
            position,
            size,
            font_size,
            color,
            overlay_color,
            visible,
            button_image,
            hovered_button_image,
            background_image,
            gap,
            on_click_raw,
            on_click_span,
            on_click_call_span,
            helper_art,
            resolved_rect,
            children: Vec::new(),
        });

        if let Some(pid) = parent {
            self.nodes[pid].children.push(id);
        } else {
            self.root_ids.push(id);
        }

        let is_unsized_button_wrapper =
            kind == UiWidgetKind::Button && !has_size && chain.trailing_block.is_some();
        let child_parent_rect = if is_unsized_button_wrapper {
            if !has_position {
                parent_rect
            } else {
                [lx, ly, parent_rect[2], parent_rect[3]]
            }
        } else {
            resolved_rect
        };

        if let Some(tb) = chain.trailing_block {
            self.walk_block(tb, Some(id), depth + 1, child_parent_rect);
            // Shrink-wrap unsized button wrappers (e.g. `button { image(...).at(.rel(...)) }`)
            // to the union bounding box of their laid-out children.
            if is_unsized_button_wrapper && !self.nodes[id].children.is_empty() {
                let mut min_x = f32::INFINITY;
                let mut min_y = f32::INFINITY;
                let mut max_x = f32::NEG_INFINITY;
                let mut max_y = f32::NEG_INFINITY;
                for &cid in &self.nodes[id].children {
                    let cr = self.nodes[cid].resolved_rect;
                    min_x = min_x.min(cr[0]);
                    min_y = min_y.min(cr[1]);
                    max_x = max_x.max(cr[0] + cr[2]);
                    max_y = max_y.max(cr[1] + cr[3]);
                }
                if min_x.is_finite() && min_y.is_finite() && max_x > min_x && max_y > min_y {
                    self.nodes[id].resolved_rect = [min_x, min_y, max_x - min_x, max_y - min_y];
                }
            }
        } else if kind == UiWidgetKind::ChoiceOptions {
            for arg in chain.root_args {
                if let ExprKind::Lambda { body, .. } = &arg.value.kind {
                    self.walk_block(body, Some(id), depth + 1, child_parent_rect);
                }
            }
            if !self.nodes[id].children.is_empty() {
                let first_rect = self.nodes[self.nodes[id].children[0]].resolved_rect;
                self.nodes[id].resolved_rect[2] =
                    self.nodes[id].resolved_rect[2].max(first_rect[2]);
                self.nodes[id].resolved_rect[3] =
                    self.nodes[id].resolved_rect[3].max(first_rect[3]);
            }
        }
        if chain.trailing_block.is_some() || kind == UiWidgetKind::ChoiceOptions {
            // Flow-stack direct children inside Column / Row / ChoiceOptions when they omit explicit `.at(...)`.
            if matches!(kind, UiWidgetKind::Column | UiWidgetKind::Row | UiWidgetKind::ChoiceOptions) {
                let child_ids = self.nodes[id].children.clone();
                let mut cursor_x = resolved_rect[0];
                let mut cursor_y = resolved_rect[1];
                let is_row = kind == UiWidgetKind::Row;
                for cid in child_ids {
                    if self.nodes[cid].position.is_some() {
                        continue;
                    }
                    let old = self.nodes[cid].resolved_rect;
                    let dx = cursor_x - old[0];
                    let dy = cursor_y - old[1];
                    if dx.abs() > 0.01 || dy.abs() > 0.01 {
                        offset_subtree(&mut self.nodes, cid, dx, dy);
                    }
                    if is_row {
                        cursor_x += old[2] + gap;
                    } else {
                        cursor_y += old[3] + gap;
                    }
                }
            }
        }
    }
}

fn offset_subtree(nodes: &mut [UiWidgetNode], id: usize, dx: f32, dy: f32) {
    nodes[id].resolved_rect[0] += dx;
    nodes[id].resolved_rect[1] += dy;
    let children = nodes[id].children.clone();
    for cid in children {
        offset_subtree(nodes, cid, dx, dy);
    }
}

struct WidgetModifier<'a> {
    name: String,
    dot_span: Span,
    call_span: Span,
    args: &'a [hiraku_script::ast::Argument],
    trailing_block: Option<&'a Block>,
}

struct WidgetChain<'a> {
    callee_name: String,
    outer_span: Span,
    root_args: &'a [hiraku_script::ast::Argument],
    trailing_block: Option<&'a Block>,
    modifiers: Vec<WidgetModifier<'a>>,
}

fn unwrap_widget_chain<'a>(expr: &'a Expr) -> Option<WidgetChain<'a>> {
    let mut modifiers = Vec::new();
    let mut cur = expr;
    let outer_span = expr.span;

    loop {
        match &cur.kind {
            ExprKind::Call {
                callee,
                arguments,
                trailing_block,
                ..
            } => match &callee.kind {
                ExprKind::Member { object, name } => {
                    modifiers.push(WidgetModifier {
                        name: name.clone(),
                        dot_span: Span::new(
                            object.span.end,
                            callee.span.end.saturating_sub(object.span.end) as u32,
                        ),
                        call_span: cur.span,
                        args: arguments.as_slice(),
                        trailing_block: trailing_block.as_ref(),
                    });
                    cur = object;
                }
                ExprKind::Ident(name) => {
                    modifiers.reverse();
                    return Some(WidgetChain {
                        callee_name: name.clone(),
                        outer_span,
                        root_args: arguments.as_slice(),
                        trailing_block: trailing_block.as_ref(),
                        modifiers,
                    });
                }
                _ => return None,
            },
            _ => return None,
        }
    }
}

fn is_passthrough_wrapper(name: &str) -> bool {
    matches!(
        name,
        "languageFont" | "advController" | "styled" | "wrap"
    )
}

fn is_recognized_widget(name: &str) -> bool {
    matches!(
        name,
        "canvas"
            | "screen"
            | "column"
            | "row"
            | "image"
            | "art"
            | "text"
            | "button"
            | "choiceOptions"
            | "slider"
            | "toggle"
            | "textInput"
            | "scroll"
    )
}

fn extract_string_literal(expr: &Expr) -> Option<String> {
    match &expr.kind {
        ExprKind::String { value, .. } => Some(value.clone()),
        _ => None,
    }
}

fn eval_f32(expr: &Expr) -> Option<f32> {
    match &expr.kind {
        ExprKind::Integer(v) => Some(*v as f32),
        ExprKind::Number { value, .. } => Some(*value as f32),
        ExprKind::UnaryMinus(inner) => eval_f32(inner).map(|v| -v),
        ExprKind::Binary { left, op, right } => {
            let l = eval_f32(left)?;
            let r = eval_f32(right)?;
            match op {
                hiraku_script::ast::BinaryOp::Add => Some(l + r),
                hiraku_script::ast::BinaryOp::Subtract => Some(l - r),
                hiraku_script::ast::BinaryOp::Multiply => Some(l * r),
                hiraku_script::ast::BinaryOp::Divide if r.abs() > 1e-6 => Some(l / r),
                _ => None,
            }
        }
        _ => None,
    }
}

fn parse_coord_expr(expr: &Expr) -> Option<(UiCoordUnit, f32, f32)> {
    if let ExprKind::Call {
        callee, arguments, ..
    } = &expr.kind
        && let ExprKind::Symbol(sym) = &callee.kind
        && arguments.len() >= 2
    {
        let unit = match sym.as_str() {
            "abs" => UiCoordUnit::Abs,
            "rel" => UiCoordUnit::Rel,
            _ => return None,
        };
        let a = eval_f32(&arguments[0].value)?;
        let b = eval_f32(&arguments[1].value)?;
        return Some((unit, a, b));
    }
    None
}

fn build_widget_label(kind: UiWidgetKind, literal: Option<&str>, raw: Option<&str>) -> String {
    let base = kind.display_name();
    if let Some(lit) = literal
        && !lit.is_empty()
    {
        let short: String = lit.chars().take(24).collect();
        return format!("{base} \"{short}\"");
    }
    if let Some(r) = raw
        && !r.is_empty()
    {
        let short: String = r.chars().take(22).collect();
        return format!("{base} ({short})");
    }
    base.to_string()
}

fn format_coord_num(v: f32) -> String {
    if (v - v.round()).abs() < 0.05 {
        format!("{}", v.round() as i64)
    } else {
        format!("{v:.2}")
    }
}

fn apply_span_replacements(source: &str, mut edits: Vec<(Range<usize>, String)>) -> String {
    edits.sort_by(|a, b| b.0.start.cmp(&a.0.start));
    let mut out = source.to_string();
    for (range, rep) in edits {
        if range.start <= range.end && range.end <= out.len() {
            out.replace_range(range, &rep);
        }
    }
    out
}

/// Losslessly update a widget's position and size in `.ui.hks` source, preserving `.abs` vs `.rel`
/// units and `art(asset, x, y, w, h)` helper calls when present.
pub fn update_widget_rect(
    source: &str,
    node: &UiWidgetNode,
    parent_rect: [f32; 4],
    new_x: f32,
    new_y: f32,
    new_w: f32,
    new_h: f32,
) -> String {
    let rel_x = new_x - parent_rect[0];
    let rel_y = new_y - parent_rect[1];
    let clamped_w = new_w.max(8.0);
    let clamped_h = new_h.max(8.0);

    if let Some(art) = &node.helper_art {
        return apply_span_replacements(
            source,
            vec![
                (art.x_span.clone(), format_coord_num(rel_x)),
                (art.y_span.clone(), format_coord_num(rel_y)),
                (art.w_span.clone(), format_coord_num(clamped_w)),
                (art.h_span.clone(), format_coord_num(clamped_h)),
            ],
        );
    }

    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    let mut append_suffix = String::new();

    if let Some(pos) = &node.position {
        let rep = match pos.unit {
            UiCoordUnit::Abs => format!(
                ".abs({}, {})",
                format_coord_num(rel_x),
                format_coord_num(rel_y)
            ),
            UiCoordUnit::Rel => {
                let px = if parent_rect[2] > 1.0 {
                    rel_x / parent_rect[2] * 100.0
                } else {
                    0.0
                };
                let py = if parent_rect[3] > 1.0 {
                    rel_y / parent_rect[3] * 100.0
                } else {
                    0.0
                };
                format!(".rel({px:.3}, {py:.3})")
            }
        };
        edits.push((pos.arg_span.clone(), rep));
    } else if (new_x - node.resolved_rect[0]).abs() > 0.5
        || (new_y - node.resolved_rect[1]).abs() > 0.5
    {
        append_suffix.push_str(&format!(
            ".at(.abs({}, {}))",
            format_coord_num(rel_x),
            format_coord_num(rel_y)
        ));
    }

    if let Some(sz) = &node.size {
        let rep = match sz.unit {
            UiCoordUnit::Abs => format!(
                ".abs({}, {})",
                format_coord_num(clamped_w),
                format_coord_num(clamped_h)
            ),
            UiCoordUnit::Rel => {
                let pw = if parent_rect[2] > 1.0 {
                    clamped_w / parent_rect[2] * 100.0
                } else {
                    10.0
                };
                let ph = if parent_rect[3] > 1.0 {
                    clamped_h / parent_rect[3] * 100.0
                } else {
                    10.0
                };
                format!(".rel({pw:.3}, {ph:.3})")
            }
        };
        edits.push((sz.arg_span.clone(), rep));
    } else {
        append_suffix.push_str(&format!(
            ".size(.abs({}, {}))",
            format_coord_num(clamped_w),
            format_coord_num(clamped_h)
        ));
    }

    if !append_suffix.is_empty() {
        edits.push((node.expr_span.end..node.expr_span.end, append_suffix));
    }

    apply_span_replacements(source, edits)
}

/// Losslessly update a widget's primary text or image asset expression.
pub fn update_widget_content(source: &str, node: &UiWidgetNode, new_expr: &str) -> String {
    let trimmed = new_expr.trim();
    if trimmed.is_empty() {
        return source.to_string();
    }
    if let Some(span) = &node.content_span {
        return apply_span_replacements(source, vec![(span.clone(), trimmed.to_string())]);
    }
    source.to_string()
}

/// Losslessly update or append `.fontSize(v)` on a widget.
pub fn update_widget_font_size(source: &str, node: &UiWidgetNode, new_size: f32) -> String {
    let clamped = new_size.clamp(8.0, 240.0);
    let rep = format!(".fontSize({})", format_coord_num(clamped));
    if let Some(fs) = &node.font_size {
        apply_span_replacements(source, vec![(fs.call_span.clone(), rep)])
    } else {
        apply_span_replacements(source, vec![(node.expr_span.end..node.expr_span.end, rep)])
    }
}

/// Losslessly update or append `.color(r, g, b, a)` on a widget.
pub fn update_widget_color(
    source: &str,
    node: &UiWidgetNode,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
) -> String {
    let rep = format!(
        ".color({:.3}, {:.3}, {:.3}, {:.3})",
        r.clamp(0.0, 1.0),
        g.clamp(0.0, 1.0),
        b.clamp(0.0, 1.0),
        a.clamp(0.0, 1.0)
    );
    if let Some(c) = &node.color {
        apply_span_replacements(source, vec![(c.call_span.clone(), rep)])
    } else {
        apply_span_replacements(source, vec![(node.expr_span.end..node.expr_span.end, rep)])
    }
}

/// Losslessly update or append `.visible(expr)` on a widget.
pub fn update_widget_visible(source: &str, node: &UiWidgetNode, new_expr: &str) -> String {
    let trimmed = new_expr.trim();
    if trimmed.is_empty() {
        if let Some(v) = &node.visible {
            return apply_span_replacements(source, vec![(v.call_span.clone(), String::new())]);
        }
        return source.to_string();
    }
    if let Some(v) = &node.visible {
        apply_span_replacements(source, vec![(v.arg_span.clone(), trimmed.to_string())])
    } else {
        apply_span_replacements(
            source,
            vec![(node.expr_span.end..node.expr_span.end, format!(".visible({trimmed})"))],
        )
    }
}

/// Losslessly update or append `.buttonImage(expr)` on a widget.
pub fn update_widget_button_image(source: &str, node: &UiWidgetNode, new_expr: &str) -> String {
    let trimmed = new_expr.trim();
    if trimmed.is_empty() {
        if let Some(p) = &node.button_image {
            return apply_span_replacements(source, vec![(p.call_span.clone(), String::new())]);
        }
        return source.to_string();
    }
    if let Some(p) = &node.button_image {
        apply_span_replacements(source, vec![(p.arg_span.clone(), trimmed.to_string())])
    } else {
        apply_span_replacements(
            source,
            vec![(node.expr_span.end..node.expr_span.end, format!(".buttonImage({trimmed})"))],
        )
    }
}

/// Losslessly update or append `.hoveredButtonImage(expr)` on a widget.
pub fn update_widget_hovered_button_image(
    source: &str,
    node: &UiWidgetNode,
    new_expr: &str,
) -> String {
    let trimmed = new_expr.trim();
    if trimmed.is_empty() {
        if let Some(p) = &node.hovered_button_image {
            return apply_span_replacements(source, vec![(p.call_span.clone(), String::new())]);
        }
        return source.to_string();
    }
    if let Some(p) = &node.hovered_button_image {
        apply_span_replacements(source, vec![(p.arg_span.clone(), trimmed.to_string())])
    } else {
        apply_span_replacements(
            source,
            vec![(
                node.expr_span.end..node.expr_span.end,
                format!(".hoveredButtonImage({trimmed})"),
            )],
        )
    }
}

/// Losslessly update or append `.onClick { body }` on a widget.
pub fn update_widget_on_click(source: &str, node: &UiWidgetNode, new_body: &str) -> String {
    let trimmed = new_body.trim();
    if trimmed.is_empty() {
        if let Some(cs) = &node.on_click_call_span {
            return apply_span_replacements(source, vec![(cs.clone(), String::new())]);
        }
        return source.to_string();
    }
    let body = trimmed
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .unwrap_or(trimmed)
        .trim();
    if let Some(span) = &node.on_click_span {
        apply_span_replacements(source, vec![(span.clone(), format!("{{ {body} }}"))])
    } else {
        apply_span_replacements(
            source,
            vec![(node.expr_span.end..node.expr_span.end, format!(".onClick {{ {body} }}"))],
        )
    }
}

/// Insert a new widget statement cleanly at the end of a container block (or root `canvas`).
pub fn insert_widget_into_container(
    source: &str,
    container: Option<&UiWidgetNode>,
    kind: UiInsertWidgetKind,
    canvas_size: (u32, u32),
    default_texture: Option<&str>,
) -> String {
    let Some(block_span) = container.and_then(|c| c.block_span.as_ref()) else {
        return source.to_string();
    };
    let close_brace = block_span.end.saturating_sub(1);
    if close_brace > source.len() || source.as_bytes().get(close_brace) != Some(&b'}') {
        return source.to_string();
    }

    let cw = canvas_size.0.max(1) as f32;
    let ch = canvas_size.1.max(1) as f32;
    let cx = (cw * 0.25).round();
    let cy = (ch * 0.35).round();

    let indent = "        ";
    let snippet = match kind {
        UiInsertWidgetKind::Image => {
            let asset = default_texture.unwrap_or("bg/placeholder");
            format!("{indent}image(\"{asset}\").at(.abs({cx}, {cy})).size(.abs(480, 270))\n")
        }
        UiInsertWidgetKind::Text => {
            format!(
                "{indent}text(\"New Label\").at(.abs({cx}, {cy})).size(.abs(520, 72)).fontSize(42).color(1, 1, 1, 1)\n"
            )
        }
        UiInsertWidgetKind::Button => {
            format!(
                "{indent}button {{ text(\"Button\").fontSize(36).color(1, 1, 1, 1) }}.at(.abs({cx}, {cy})).size(.abs(320, 88)).onClick {{ () }}\n"
            )
        }
        UiInsertWidgetKind::ImageButton => {
            let asset = default_texture.unwrap_or("ui/button");
            format!(
                "{indent}button {{ spacer() }}.at(.abs({cx}, {cy})).size(.abs(260, 84)).buttonImage(\"{asset}\").hoveredButtonImage(\"{asset}\").onClick {{ () }}\n"
            )
        }
        UiInsertWidgetKind::Column => {
            format!("{indent}column {{\n{indent}}}.at(.abs({cx}, {cy})).size(.abs(420, 300)).gap(12)\n")
        }
        UiInsertWidgetKind::Row => {
            format!("{indent}row {{\n{indent}}}.at(.abs({cx}, {cy})).size(.abs(600, 100)).gap(16)\n")
        }
    };

    // Preserve indentation before closing `}`
    let line_start = source[..close_brace]
        .rfind('\n')
        .map(|i| i + 1)
        .unwrap_or(0);
    let prefix_on_close_line = &source[line_start..close_brace];
    let insert_at = if prefix_on_close_line.trim().is_empty() {
        line_start
    } else {
        close_brace
    };

    let mut out = source.to_string();
    let mut to_insert = snippet;
    if insert_at == close_brace && !out[..insert_at].ends_with('\n') {
        to_insert.insert(0, '\n');
    }
    out.insert_str(insert_at, &to_insert);
    out
}

/// Delete a widget expression (and its full line when it occupies the whole line).
pub fn delete_widget_node(source: &str, node: &UiWidgetNode) -> String {
    let range = full_widget_line_range(source, node);
    let mut out = source.to_string();
    out.replace_range(range, "");
    out
}

fn full_widget_line_range(source: &str, node: &UiWidgetNode) -> Range<usize> {
    let mut start = node.expr_span.start.min(source.len());
    let mut end = node.expr_span.end.min(source.len());
    let line_start = source[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line_end = source[end..]
        .find('\n')
        .map(|i| end + i + 1)
        .unwrap_or(source.len());
    if source[line_start..start].trim().is_empty() && source[end..line_end].trim().is_empty() {
        start = line_start;
        end = line_end;
    }
    start..end
}

/// Reorder a widget relative to its sibling in the same container (e.g. send a background Image
/// behind Text/Buttons). Returns `(updated_source, new_node_id)` when a swap was possible,
/// tracking the moved widget's exact new AST node ID even when swapping across multi-child
/// containers like `Column` or `Row`.
pub fn move_widget_sibling(
    source: &str,
    model: &UiDocumentModel,
    node_id: usize,
    move_up: bool,
    canvas_size: (u32, u32),
) -> Option<(String, usize)> {
    let node = model.node(node_id)?;
    let parent_id = node.parent_id;
    let siblings: &[usize] = match parent_id {
        Some(pid) => &model.node(pid)?.children,
        None => &model.root_ids,
    };
    let pos = siblings.iter().position(|&id| id == node_id)?;
    let target_pos = if move_up {
        pos.checked_sub(1)?
    } else {
        (pos + 1 < siblings.len()).then_some(pos + 1)?
    };
    let a = model.node(siblings[pos.min(target_pos)])?;
    let b = model.node(siblings[pos.max(target_pos)])?;
    let ra = full_widget_line_range(source, a);
    let rb = full_widget_line_range(source, b);
    if ra.end > rb.start {
        return None;
    }
    let text_a = source[ra.clone()].to_string();
    let text_b = source[rb.clone()].to_string();
    let mut out = String::with_capacity(source.len());
    out.push_str(&source[..ra.start]);
    out.push_str(&text_b);
    out.push_str(&source[ra.end..rb.start]);
    out.push_str(&text_a);
    out.push_str(&source[rb.end..]);

    // Re-parse to locate the moved widget's exact new node ID at `target_pos` inside the same parent.
    let reparsed = parse_ui_document(&out, canvas_size);
    let new_id = match parent_id {
        Some(pid) => reparsed
            .node(pid)
            .and_then(|p| p.children.get(target_pos).copied())
            .unwrap_or(node_id),
        None => reparsed.root_ids.get(target_pos).copied().unwrap_or(node_id),
    };
    Some((out, new_id))
}

/// Generate a clean, engine-validated `.ui.hks` starter template scaled to `canvas_size`.
pub fn ui_screen_template(template: UiScreenTemplate, canvas_size: (u32, u32)) -> String {
    let w = canvas_size.0.max(640) as f32;
    let h = canvas_size.1.max(360) as f32;
    let sx = w / 1920.0;
    let sy = h / 1080.0;
    let s = sx.min(sy);
    let p = |v: f32| (v * sx).round() as i64;
    let q = |v: f32| (v * sy).round() as i64;
    let f = |v: f32| (v * s).round().max(18.0) as i64;

    match template {
        UiScreenTemplate::Dialogue => format!(
            "global fn view() -> UiNode {{\n\
             \x20   canvas {{\n\
             \x20       column {{\n\
             \x20           text(dialogue.speaker).at(.abs({}, {})).size(.abs({}, {})).fontSize({}).color(0.95, 0.72, 0.82, 1.0).visible(dialogue.speaker != \"\")\n\
             \x20           text(dialogue.text).at(.abs({}, {})).size(.abs({}, {})).fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20       }}.at(.abs({}, {})).size(.abs({}, {})).overlay(0.05, 0.06, 0.09, 0.84).visible(dialogue.visible)\n\
             \x20   }}\n\
             }}\n",
            p(64.0), q(24.0), p(640.0), q(64.0), f(40.0),
            p(64.0), q(96.0), p(1460.0), q(180.0), f(34.0),
            p(160.0), q(760.0), p(1600.0), q(280.0),
        ),
        UiScreenTemplate::Choice => format!(
            "global fn view() -> UiNode {{\n\
             \x20   canvas {{\n\
             \x20       column {{\n\
             \x20           text(choice.prompt).fontSize({}).color(1.0, 1.0, 1.0, 0.92)\n\
             \x20           choiceOptions {{ index: Int, label: String ->\n\
             \x20               button(index) {{\n\
             \x20                   text(label).fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20               }}.size(.abs({}, {})).overlay(0.12, 0.14, 0.20, 0.90)\n\
             \x20           }}.gap({})\n\
             \x20       }}.at(.abs({}, {})).size(.abs({}, {})).gap({})\n\
             \x20   }}.overlay(0.0, 0.0, 0.0, 0.52)\n\
             }}\n",
            f(36.0), f(38.0), p(960.0), q(112.0), q(20.0),
            p(480.0), q(280.0), p(960.0), q(520.0), q(24.0),
        ),
        UiScreenTemplate::Title => format!(
            "global fn view(close: Fn(String) -> Unit) -> UiNode {{\n\
             \x20   canvas {{\n\
             \x20       text(\"Visual Novel Title\").at(.abs({}, {})).size(.abs({}, {})).fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20       column {{\n\
             \x20           button {{\n\
             \x20               text(\"New Game\").fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20           }}.size(.abs({}, {})).overlay(0.16, 0.20, 0.28, 0.90).onClick {{ close(\"newGame\") }}\n\
             \x20           button {{\n\
             \x20               text(\"Settings\").fontSize({}).color(0.92, 0.94, 0.98, 1.0)\n\
             \x20           }}.size(.abs({}, {})).overlay(0.12, 0.14, 0.20, 0.85).onClick {{ close(\"settings\") }}\n\
             \x20       }}.at(.abs({}, {})).size(.abs({}, {})).gap({})\n\
             \x20   }}.overlay(0.04, 0.05, 0.08, 0.92)\n\
             }}\n",
            p(180.0), q(180.0), p(1200.0), q(140.0), f(84.0),
            f(38.0), p(420.0), q(96.0),
            f(38.0), p(420.0), q(96.0),
            p(180.0), q(640.0), p(420.0), q(240.0), q(20.0),
        ),
        UiScreenTemplate::Menu => format!(
            "global fn view(close: Fn() -> Unit) -> UiNode {{\n\
             \x20   canvas {{\n\
             \x20       column {{\n\
             \x20           text(\"MENU\").fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20           button {{ text(\"Resume\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.16, 0.20, 0.28, 0.92).onClick {{ close() }}\n\
             \x20           button {{ text(\"Save\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.12, 0.14, 0.20, 0.90).onClick {{ ui.open(.save) }}\n\
             \x20           button {{ text(\"Load\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.12, 0.14, 0.20, 0.90).onClick {{ ui.open(.load) }}\n\
             \x20           button {{ text(\"History\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.12, 0.14, 0.20, 0.90).enabled(input.history).onClick {{ if input.history {{ ui.open(.history) }}; () }}\n\
             \x20           button {{ text(\"Settings\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.12, 0.14, 0.20, 0.90).onClick {{ ui.open(.settings) }}\n\
             \x20           button {{ text(\"Return to Title\").fontSize({}).color(0.96, 0.72, 0.72, 1) }}.size(.abs({}, {})).overlay(0.24, 0.10, 0.12, 0.90).onClick {{ story.goto(@root.startup, .{{ reset: .session }}) }}\n\
             \x20       }}.at(.abs({}, {})).size(.abs({}, {})).gap({})\n\
             \x20   }}.overlay(0.0, 0.0, 0.0, 0.72).onBack {{ close() }}\n\
             }}\n",
            f(48.0),
            f(32.0), p(420.0), q(80.0),
            f(32.0), p(420.0), q(80.0),
            f(32.0), p(420.0), q(80.0),
            f(32.0), p(420.0), q(80.0),
            f(32.0), p(420.0), q(80.0),
            f(32.0), p(420.0), q(80.0),
            p(750.0), q(160.0), p(420.0), q(760.0), q(18.0),
        ),
        UiScreenTemplate::Save => format!(
            "fn slotLabel(slot: String, idx: Int) -> String {{\n\
             \x20   if storage.exists(slot) {{\n\
             \x20       let d = storage.details(slot)\n\
             \x20       if d.line != \"\" {{ return \"Slot \" + idx.toString() + \": \" + d.line }}\n\
             \x20       return \"Slot \" + idx.toString() + \": Saved\"\n\
             \x20   }}\n\
             \x20   \"Slot \" + idx.toString() + \" — Empty\"\n\
             }}\n\n\
             global fn view(close: Fn() -> Unit) -> UiNode {{\n\
             \x20   canvas {{\n\
             \x20       column {{\n\
             \x20           text(\"SAVE DATA\").fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20           button {{ text(slotLabel(\"slot_1\", 1)).fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).onClick {{ storage.save(\"slot_1\") }}\n\
             \x20           button {{ text(slotLabel(\"slot_2\", 2)).fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).onClick {{ storage.save(\"slot_2\") }}\n\
             \x20           button {{ text(slotLabel(\"slot_3\", 3)).fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).onClick {{ storage.save(\"slot_3\") }}\n\
             \x20           button {{ text(slotLabel(\"slot_4\", 4)).fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).onClick {{ storage.save(\"slot_4\") }}\n\
             \x20           button {{ text(\"Back\").fontSize({}).color(0.92, 0.94, 0.98, 1) }}.size(.abs({}, {})).overlay(0.18, 0.12, 0.14, 0.90).onClick {{ close() }}\n\
             \x20       }}.at(.abs({}, {})).size(.abs({}, {})).gap({})\n\
             \x20   }}.overlay(0.03, 0.04, 0.07, 0.88).onBack {{ close() }}\n\
             }}\n",
            f(48.0),
            f(30.0), p(1200.0), q(110.0),
            f(30.0), p(1200.0), q(110.0),
            f(30.0), p(1200.0), q(110.0),
            f(30.0), p(1200.0), q(110.0),
            f(30.0), p(320.0), q(76.0),
            p(360.0), q(120.0), p(1200.0), q(820.0), q(20.0),
        ),
        UiScreenTemplate::Load => format!(
            "fn slotLabel(slot: String, idx: Int) -> String {{\n\
             \x20   if storage.exists(slot) {{\n\
             \x20       let d = storage.details(slot)\n\
             \x20       if d.line != \"\" {{ return \"Slot \" + idx.toString() + \": \" + d.line }}\n\
             \x20       return \"Slot \" + idx.toString() + \": Saved\"\n\
             \x20   }}\n\
             \x20   \"Slot \" + idx.toString() + \" — Empty\"\n\
             }}\n\n\
             global fn view(close: Fn() -> Unit) -> UiNode {{\n\
             \x20   canvas {{\n\
             \x20       column {{\n\
             \x20           text(\"LOAD DATA\").fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20           button {{ text(slotLabel(\"slot_1\", 1)).fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).enabled(storage.exists(\"slot_1\")).onClick {{ storage.load(\"slot_1\") }}\n\
             \x20           button {{ text(slotLabel(\"slot_2\", 2)).fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).enabled(storage.exists(\"slot_2\")).onClick {{ storage.load(\"slot_2\") }}\n\
             \x20           button {{ text(slotLabel(\"slot_3\", 3)).fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).enabled(storage.exists(\"slot_3\")).onClick {{ storage.load(\"slot_3\") }}\n\
             \x20           button {{ text(slotLabel(\"slot_4\", 4)).fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).enabled(storage.exists(\"slot_4\")).onClick {{ storage.load(\"slot_4\") }}\n\
             \x20           button {{ text(\"Back\").fontSize({}).color(0.92, 0.94, 0.98, 1) }}.size(.abs({}, {})).overlay(0.18, 0.12, 0.14, 0.90).onClick {{ close() }}\n\
             \x20       }}.at(.abs({}, {})).size(.abs({}, {})).gap({})\n\
             \x20   }}.overlay(0.03, 0.04, 0.07, 0.88).onBack {{ close() }}\n\
             }}\n",
            f(48.0),
            f(30.0), p(1200.0), q(110.0),
            f(30.0), p(1200.0), q(110.0),
            f(30.0), p(1200.0), q(110.0),
            f(30.0), p(1200.0), q(110.0),
            f(30.0), p(320.0), q(76.0),
            p(360.0), q(120.0), p(1200.0), q(820.0), q(20.0),
        ),
        UiScreenTemplate::History => format!(
            "global fn view(close: Fn() -> Unit) -> UiNode {{\n\
             \x20   let entries = history.entries\n\
             \x20   let total = count(entries)\n\
             \x20   var start = total - 5\n\
             \x20   if start < 0 {{ start = 0 }}\n\
             \x20   canvas {{\n\
             \x20       column {{\n\
             \x20           text(\"BACKLOG\").fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20           var i = start\n\
             \x20           while i < total {{\n\
             \x20               let e = item(entries, i)\n\
             \x20               column {{\n\
             \x20                   text(e.speaker).fontSize({}).color(0.95, 0.76, 0.86, 1.0).visible(e.speaker != \"\")\n\
             \x20                   text(e.text).fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20               }}.size(.abs({}, {})).overlay(0.10, 0.12, 0.18, 0.86)\n\
             \x20               i = i + 1\n\
             \x20           }}\n\
             \x20           button {{ text(\"Close\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.18, 0.14, 0.22, 0.92).onClick {{ close() }}\n\
             \x20       }}.at(.abs({}, {})).size(.abs({}, {})).gap({})\n\
             \x20   }}.overlay(0.03, 0.04, 0.07, 0.90).onBack {{ close() }}\n\
             }}\n",
            f(48.0), f(28.0), f(30.0), p(1400.0), q(116.0),
            f(30.0), p(280.0), q(74.0),
            p(260.0), q(90.0), p(1400.0), q(880.0), q(16.0),
        ),
        UiScreenTemplate::Settings => format!(
            "global fn view(close: Fn() -> Unit) -> UiNode {{\n\
             \x20   canvas {{\n\
             \x20       column {{\n\
             \x20           text(\"SETTINGS\").fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20           row {{\n\
             \x20               text(\"BGM Volume\").size(.abs({}, {})).fontSize({}).color(1, 1, 1, 1)\n\
             \x20               button {{ text(\"Mute\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).onClick {{ audio.setBgmVolume(0.0) }}\n\
             \x20               button {{ text(\"50%\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).onClick {{ audio.setBgmVolume(0.5) }}\n\
             \x20               button {{ text(\"100%\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).onClick {{ audio.setBgmVolume(1.0) }}\n\
             \x20           }}.size(.abs({}, {})).gap({})\n\
             \x20           row {{\n\
             \x20               text(\"SFX Volume\").size(.abs({}, {})).fontSize({}).color(1, 1, 1, 1)\n\
             \x20               button {{ text(\"Mute\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).onClick {{ audio.setSfxVolume(0.0) }}\n\
             \x20               button {{ text(\"50%\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).onClick {{ audio.setSfxVolume(0.5) }}\n\
             \x20               button {{ text(\"100%\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).onClick {{ audio.setSfxVolume(1.0) }}\n\
             \x20           }}.size(.abs({}, {})).gap({})\n\
             \x20           button {{ text(\"Close\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.18, 0.14, 0.22, 0.92).onClick {{ close() }}\n\
             \x20       }}.at(.abs({}, {})).size(.abs({}, {})).gap({})\n\
             \x20   }}.overlay(0.03, 0.04, 0.07, 0.90).onBack {{ close() }}\n\
             }}\n",
            f(48.0),
            p(340.0), q(76.0), f(32.0),
            f(28.0), p(180.0), q(76.0), f(28.0), p(180.0), q(76.0), f(28.0), p(180.0), q(76.0),
            p(1000.0), q(84.0), p(16.0),
            p(340.0), q(76.0), f(32.0),
            f(28.0), p(180.0), q(76.0), f(28.0), p(180.0), q(76.0), f(28.0), p(180.0), q(76.0),
            p(1000.0), q(84.0), p(16.0),
            f(30.0), p(280.0), q(76.0),
            p(460.0), q(200.0), p(1000.0), q(560.0), q(28.0),
        ),
        UiScreenTemplate::Overlay => format!(
            "global fn view() -> UiNode {{\n\
             \x20   canvas {{\n\
             \x20       text(\"HUD Overlay\").at(.abs({}, {})).size(.abs({}, {})).fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20   }}\n\
             }}\n",
            p(64.0), q(48.0), p(480.0), q(72.0), f(36.0),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_abs_and_rel_ui_scripts_and_applies_lossless_edits() {
        let src = ui_screen_template(UiScreenTemplate::Dialogue, (2560, 1440));
        let diags = hiraku_engine::authoring::check_ui_source("ui/dialogue.hks", &src);
        assert!(diags.is_empty(), "dialogue template must compile cleanly: {diags:?}");

        let model = parse_ui_document(&src, (2560, 1440));
        assert!(model.parse_error.is_none());
        assert!(model.nodes.len() >= 4, "expected canvas + column + 2 texts, got {}", model.nodes.len());

        let speaker = model
            .nodes
            .iter()
            .find(|n| n.kind == UiWidgetKind::Text && n.content_raw.as_deref() == Some("dialogue.speaker"))
            .expect("speaker text widget");
        let parent_rect = model.nodes[speaker.parent_id.unwrap()].resolved_rect;
        let updated = update_widget_rect(
            &src,
            speaker,
            parent_rect,
            parent_rect[0] + 120.0,
            parent_rect[1] + 40.0,
            720.0,
            88.0,
        );
        assert!(updated.contains(".abs(120, 40)"));
        assert!(updated.contains(".abs(720, 88)"));
        let diags2 = hiraku_engine::authoring::check_ui_source("ui/dialogue.hks", &updated);
        assert!(diags2.is_empty(), "edited UI must still compile cleanly: {diags2:?}");

        // Test widget insertion & deletion
        let model2 = parse_ui_document(&updated, (2560, 1440));
        let root = model2.node(model2.root_container_id().unwrap());
        let with_btn = insert_widget_into_container(
            &updated,
            root,
            UiInsertWidgetKind::Button,
            (2560, 1440),
            None,
        );
        let diags3 = hiraku_engine::authoring::check_ui_source("ui/dialogue.hks", &with_btn);
        assert!(diags3.is_empty(), "inserted button must compile cleanly: {diags3:?}");

        // Test widget reordering across multi-child Column container tracks exact new node ID
        let title_src = ui_screen_template(UiScreenTemplate::Title, (1920, 1080));
        let title_m0 = parse_ui_document(&title_src, (1920, 1080));
        let root0 = title_m0.node(title_m0.root_container_id().unwrap());
        let with_bg = insert_widget_into_container(
            &title_src,
            root0,
            UiInsertWidgetKind::Image,
            (1920, 1080),
            Some("title/background"),
        );
        let m1 = parse_ui_document(&with_bg, (1920, 1080));
        let img_id1 = m1.nodes.iter().find(|n| n.kind == UiWidgetKind::Image).unwrap().id;
        let (swapped1, img_id2) =
            move_widget_sibling(&with_bg, &m1, img_id1, true, (1920, 1080)).unwrap();
        let m2 = parse_ui_document(&swapped1, (1920, 1080));
        assert_eq!(m2.node(img_id2).unwrap().kind, UiWidgetKind::Image);
        let (swapped2, img_id3) =
            move_widget_sibling(&swapped1, &m2, img_id2, true, (1920, 1080)).unwrap();
        let m3 = parse_ui_document(&swapped2, (1920, 1080));
        assert_eq!(m3.node(img_id3).unwrap().kind, UiWidgetKind::Image);
        assert_eq!(m3.nodes[0].children[0], img_id3, "Image should now be first child of Canvas");

        // Validate all standalone VN UI screen templates compile cleanly with engine
        for tmpl in [
            UiScreenTemplate::Dialogue,
            UiScreenTemplate::Choice,
            UiScreenTemplate::Title,
            UiScreenTemplate::Save,
            UiScreenTemplate::Load,
            UiScreenTemplate::History,
            UiScreenTemplate::Settings,
            UiScreenTemplate::Overlay,
        ] {
            let s = ui_screen_template(tmpl, (1920, 1080));
            let d = hiraku_engine::authoring::check_ui_source(tmpl.default_path(), &s);
            assert!(d.is_empty(), "{tmpl:?} template failed validation: {d:?}");
        }
    }

    #[test]
    fn parses_complex_rel_and_helper_ui_layouts() {
        let helper_src = r#"
fn art(tex: String) -> UiNode {
    image(tex)
}
global fn view() -> UiNode {
    canvas {
        art("ui/adv/frame/bottom").at(.abs(0, 1040)).size(.abs(2560, 400))
    }
}
"#;
        let model = parse_ui_document(helper_src, (2560, 1440));
        assert!(model.parse_error.is_none());
        assert!(
            model.nodes.iter().any(|n| n.content_literal.as_deref() == Some("ui/adv/frame/bottom")),
            "should parse art() helper widgets"
        );

        let rel_src = r#"
global fn view() -> UiNode {
    canvas {
        image("ui/game/window_bg0").at(.rel(0, 72)).size(.rel(100, 28))
        button {
            image("ui/game_window/save_off").at(.rel(60, 94)).size(.rel(6, 4))
        }.onClick { ui.open(.save) }
    }
}
"#;
        let model = parse_ui_document(rel_src, (1920, 1080));
        assert!(model.parse_error.is_none());
        let bg = model
            .nodes
            .iter()
            .find(|n| n.content_literal.as_deref() == Some("ui/game/window_bg0"))
            .expect("should parse .rel() image widget");
        assert_eq!(bg.position.as_ref().unwrap().unit, UiCoordUnit::Rel);
        assert!(bg.resolved_rect[2] > 1900.0);

        let save_img = model
            .nodes
            .iter()
            .find(|n| n.content_literal.as_deref() == Some("ui/game_window/save_off"))
            .expect("should parse save button image");
        assert!(
            save_img.resolved_rect[0] > 1050.0 && save_img.resolved_rect[1] > 1000.0,
            "save_off should resolve to bottom-right, got {:?}",
            save_img.resolved_rect
        );
        let save_btn = model.node(save_img.parent_id.unwrap()).unwrap();
        assert_eq!(save_btn.kind, UiWidgetKind::Button);
        assert!(
            (save_btn.resolved_rect[0] - save_img.resolved_rect[0]).abs() < 1.0
                && (save_btn.resolved_rect[1] - save_img.resolved_rect[1]).abs() < 1.0,
            "unsized button wrapper should shrink-wrap child rect, got {:?}",
            save_btn.resolved_rect
        );
    }

    #[test]
    fn choice_options_exposes_lambda_button_for_visual_editing() {
        let src = r#"
global fn view() -> UiNode {
    canvas {
        choiceOptions { index: Int, label: String ->
            button(index) { text(label).fontSize(30) }
                .size(.abs(720, 72))
        }.gap(18)
    }
}
"#;
        let model = parse_ui_document(src, (1920, 1080));
        assert!(model.parse_error.is_none());
        let co = model
            .nodes
            .iter()
            .find(|n| n.kind == UiWidgetKind::ChoiceOptions)
            .expect("ChoiceOptions node");
        assert_eq!(co.children.len(), 1);
        let btn = model.node(co.children[0]).unwrap();
        assert_eq!(btn.kind, UiWidgetKind::Button);
        let updated = update_widget_button_image(src, btn, "\"ui/select/normal\"");
        assert!(updated.contains(".buttonImage(\"ui/select/normal\")"));
        // Resizing a flow-laid-out child inside ChoiceOptions must not pin it with `.at(.abs(0, 0))`.
        let parent_rect = model.coord_reference_rect(btn.id, (1920, 1080));
        let r = btn.resolved_rect;
        let resized = update_widget_rect(src, btn, parent_rect, r[0], r[1], 1156.0, 134.0);
        assert!(resized.contains(".size(.abs(1156, 134))"));
        assert!(
            !resized.contains(".at("),
            "resizing a flow-layout choice button should not inject `.at(...)`: {resized}"
        );
        let model2 = parse_ui_document(&updated, (1920, 1080));
        let btn2 = model2
            .nodes
            .iter()
            .find(|n| n.kind == UiWidgetKind::Button)
            .unwrap();
        assert_eq!(
            btn2.button_image.as_ref().and_then(|p| p.literal.as_deref()),
            Some("ui/select/normal")
        );
    }
}
