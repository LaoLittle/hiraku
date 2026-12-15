//! Geometric points and actor-only staging presets have distinct nominal identities.
use hiraku_script::{FunctionSignature, NativeEffect, ScriptType, StaticMemberKind, Value};
use hiraku_script::native::{FromHksValue, HksNativeType, HksScriptType, NativeError, NativeRegistry};
use serde::{Deserialize, Serialize};

/// Canonical fallback logical canvas dimensions when a project omits `canvasSize`.
pub(crate) const DEFAULT_CANVAS_SIZE: [f32; 2] = [1920.0, 1080.0];

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum Point {
    Absolute(f64, f64),
    Relative(f64, f64),
}

impl Point {
    pub(crate) fn pos(x: f64, y: f64) -> Result<Self, NativeError> {
        if ![x, y].into_iter().all(super::is_finite_f32) {
            return Err(NativeError::message("absolute position components must be finite and representable in canvas coordinates"));
        }
        Ok(Self::Absolute(x, y))
    }

    pub(crate) fn rel(x: f64, y: f64) -> Result<Self, NativeError> {
        if [x, y].into_iter().any(|value| !value.is_finite() || value.abs() > 100000.0) {
            return Err(NativeError::message("relative position components must be finite and within 100000 percent"));
        }
        Ok(Self::Relative(x, y))
    }

    /// Resolve onto centered world coordinates for the given logical canvas `[width, height]`.
    pub(crate) fn resolve_for(self, canvas: [f32; 2]) -> [f32; 2] {
        match self {
            Self::Absolute(x, y) => [x as f32, y as f32],
            // Bottom-left percentages on the centered logical canvas.
            Self::Relative(x, y) => [
                x as f32 / 100.0 * canvas[0] - canvas[0] * 0.5,
                y as f32 / 100.0 * canvas[1] - canvas[1] * 0.5,
            ],
        }
    }

    /// Convert either coordinate representation into bottom-left canvas percentages `[0..100]`.
    pub(crate) fn to_relative_percent(self, canvas: [f32; 2]) -> [f64; 2] {
        match self {
            Self::Relative(x, y) => [x, y],
            Self::Absolute(x, y) => [
                (x / f64::from(canvas[0]) + 0.5) * 100.0,
                (y / f64::from(canvas[1]) + 0.5) * 100.0,
            ],
        }
    }

    #[cfg(test)]
    pub(crate) fn resolve(self) -> [f32; 2] {
        self.resolve_for(DEFAULT_CANVAS_SIZE)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum ActorSlot { Left, Center, Right }

impl ActorSlot {
    pub(crate) fn resolve_for(self, canvas: [f32; 2]) -> [f32; 2] {
        let x = (600.0 * canvas[0]) / DEFAULT_CANVAS_SIZE[0];
        let y = (-200.0 * canvas[1]) / DEFAULT_CANVAS_SIZE[1];
        match self {
            Self::Left => [-x, y],
            Self::Center => [0.0, y],
            Self::Right => [x, y],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum ActorPlacement { Point(Point), Slot(ActorSlot) }

impl ActorPlacement {
    pub(crate) fn resolve_for(self, canvas: [f32; 2]) -> [f32; 2] {
        match self {
            Self::Point(point) => point.resolve_for(canvas),
            Self::Slot(slot) => slot.resolve_for(canvas),
        }
    }
}

impl HksScriptType for Point {
    fn hks_script_type<C>(registry: &mut NativeRegistry<C>) -> ScriptType {
        ScriptType::Enum {
            name: registry.define_type("Point"),
            arguments: Vec::new(),
            variants: [
                ("pos".into(), vec![ScriptType::Float, ScriptType::Float]),
                ("rel".into(), vec![ScriptType::Float, ScriptType::Float]),
            ].into(),
        }
    }
}

impl HksScriptType for ActorSlot {
    fn hks_script_type<C>(registry: &mut NativeRegistry<C>) -> ScriptType {
        ScriptType::Enum {
            name: registry.define_type("ActorSlot"),
            arguments: Vec::new(),
            variants: ["left", "center", "right"].into_iter().map(|name| (name.into(), Vec::new())).collect(),
        }
    }
}

impl HksScriptType for ActorPlacement {
    fn hks_script_type<C>(registry: &mut NativeRegistry<C>) -> ScriptType {
        ScriptType::Union(vec![Point::hks_script_type(registry), ActorSlot::hks_script_type(registry)])
    }
}

impl HksNativeType for Point {
    const HKS_TYPE_NAME: &'static str = "Point";
    fn encode_hks_payload(self) -> Value {
        let (variant, x, y) = match self { Self::Absolute(x, y) => ("pos", x, y), Self::Relative(x, y) => ("rel", x, y) };
        Value::Tuple(vec![Value::Symbol(variant.into()), Value::Number(x), Value::Number(y)])
    }
    fn decode_hks_payload(value: &Value) -> Result<Self, NativeError> {
        let Value::Tuple(fields) = value else { return Err(NativeError::TypeMismatch("Point")); };
        let [Value::Symbol(variant), x, y] = fields.as_slice() else { return Err(NativeError::TypeMismatch("Point")); };
        let x = f64::from_hks_value(x)?;
        let y = f64::from_hks_value(y)?;
        match variant.as_str() { "pos" => Self::pos(x, y), "rel" => Self::rel(x, y), _ => Err(NativeError::TypeMismatch("Point")) }
    }
}

impl HksNativeType for ActorSlot {
    const HKS_TYPE_NAME: &'static str = "ActorSlot";
    fn encode_hks_payload(self) -> Value {
        let variant = match self { Self::Left => "left", Self::Center => "center", Self::Right => "right" };
        Value::Tuple(vec![Value::Symbol(variant.into())])
    }
    fn decode_hks_payload(value: &Value) -> Result<Self, NativeError> {
        let Value::Tuple(fields) = value else { return Err(NativeError::TypeMismatch("ActorSlot")); };
        let [Value::Symbol(variant)] = fields.as_slice() else { return Err(NativeError::TypeMismatch("ActorSlot")); };
        match variant.as_str() { "left" => Ok(Self::Left), "center" => Ok(Self::Center), "right" => Ok(Self::Right), _ => Err(NativeError::TypeMismatch("ActorSlot")) }
    }
}

// NativeRegistry checks each argument against its registry-bound Enum schema
// before these payload conversions; a same-shaped foreign enum is not a point.
impl FromHksValue for Point {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        let Value::Typed { value, .. } = value else { return Err(NativeError::TypeMismatch("Point")); };
        Self::decode_hks_payload(value)
    }
}
impl FromHksValue for ActorSlot {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        let Value::Typed { value, .. } = value else { return Err(NativeError::TypeMismatch("ActorSlot")); };
        Self::decode_hks_payload(value)
    }
}
impl FromHksValue for ActorPlacement {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        let Value::Typed { value, .. } = value else { return Err(NativeError::TypeMismatch("Point or ActorSlot")); };
        let Value::Tuple(fields) = value.as_ref() else { return Err(NativeError::TypeMismatch("Point or ActorSlot")); };
        match fields.first() {
            Some(Value::Symbol(tag)) if matches!(tag.as_str(), "pos" | "rel") => Point::decode_hks_payload(value).map(Self::Point),
            _ => ActorSlot::decode_hks_payload(value).map(Self::Slot),
        }
    }
}

pub(crate) fn register<C: 'static>(registry: &mut NativeRegistry<C>) {
    let point_schema = Point::hks_script_type(registry);
    let point_id = registry.define_type("Point");
    for (name, constructor) in [("pos", Point::pos as fn(f64, f64) -> Result<Point, NativeError>), ("rel", Point::rel)] {
        registry.register_static_raw_fn(point_id, name, FunctionSignature {
            receiver: None, parameters: vec![ScriptType::Float, ScriptType::Float], variadic: None, result: point_schema.clone(),
            auto_bounds: Vec::new(),
        }, StaticMemberKind::Method, NativeEffect::Pure, move |_, call| {
            let [x, y] = call.arguments.as_slice() else { return Err(NativeError::Arity { expected: 2, actual: call.arguments.len() }); };
            constructor(f64::from_hks_value(&x.value)?, f64::from_hks_value(&y.value)?).map(|point| point.into_hks_typed(point_id))
        }).expect("point constructor registers once");
    }
    let slot_schema = ActorSlot::hks_script_type(registry);
    let slot_id = registry.define_type("ActorSlot");
    for (name, slot) in [("left", ActorSlot::Left), ("center", ActorSlot::Center), ("right", ActorSlot::Right)] {
        registry.register_static_raw_fn(slot_id, name, FunctionSignature {
            receiver: None, parameters: Vec::new(), variadic: None, result: slot_schema.clone(),
            auto_bounds: Vec::new(),
        }, StaticMemberKind::Getter, NativeEffect::Pure, move |_, call| {
            if !call.arguments.is_empty() { return Err(NativeError::Arity { expected: 0, actual: call.arguments.len() }); }
            Ok(slot.into_hks_typed(slot_id))
        }).expect("actor slot getter registers once");
    }
    for (name, replacement) in [
        ("pos", "use Point.pos(x, y)"),
        ("rel", "use Point.rel(x, y)"),
        ("left", "use ActorSlot.left for actors; use Point.rel(25, 50) for pictures or cameras"),
        ("center", "use ActorSlot.center for actors; use Point.rel(50, 50) for pictures or cameras"),
        ("right", "use ActorSlot.right for actors; use Point.rel(75, 50) for pictures or cameras"),
    ] {
        registry.removed_selector("Position", name, replacement).expect("removed position member");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hiraku_script::BuiltinCall;

    #[test]
    fn points_keep_canvas_units_and_validation() {
        for (point, expected) in [
            (Point::pos(-600.0, -200.0).unwrap(), [-600.0, -200.0]),
            (Point::rel(0.0, 0.0).unwrap(), [-960.0, -540.0]),
            (Point::rel(50.0, 50.0).unwrap(), [0.0, 0.0]),
            (Point::rel(100.0, 100.0).unwrap(), [960.0, 540.0]),
        ] { assert_eq!(point.resolve(), expected); }
        for value in [f64::NAN, f64::INFINITY, f64::MAX] { assert!(Point::pos(value, 0.0).is_err()); }
        assert!(Point::rel(100000.0, -100000.0).is_ok());
        assert!(Point::rel(100000.1, 0.0).is_err());
        assert!(Point::rel(f64::NAN, 0.0).is_err());
    }

    #[test]
    fn relative_points_and_slots_scale_to_declared_canvas_size() {
        let hd720 = [1280.0, 720.0];
        assert_eq!(Point::rel(0.0, 0.0).unwrap().resolve_for(hd720), [-640.0, -360.0]);
        assert_eq!(Point::rel(50.0, 50.0).unwrap().resolve_for(hd720), [0.0, 0.0]);
        assert_eq!(Point::rel(75.0, 25.0).unwrap().resolve_for(hd720), [320.0, -180.0]);
        assert_eq!(Point::rel(100.0, 100.0).unwrap().resolve_for(hd720), [640.0, 360.0]);
        assert_eq!(Point::pos(320.0, -180.0).unwrap().to_relative_percent(hd720), [75.0, 25.0]);
        assert_eq!(ActorSlot::Left.resolve_for(DEFAULT_CANVAS_SIZE), [-600.0, -200.0]);
        assert_eq!(ActorSlot::Center.resolve_for(DEFAULT_CANVAS_SIZE), [0.0, -200.0]);
        assert_eq!(ActorSlot::Right.resolve_for(DEFAULT_CANVAS_SIZE), [600.0, -200.0]);
        assert_eq!(ActorSlot::Left.resolve_for(hd720), [-400.0, -400.0 / 3.0]);
        assert_eq!(ActorSlot::Right.resolve_for(hd720), [400.0, -400.0 / 3.0]);
    }

    #[test]
    fn story_runtime_uses_configured_canvas_size_for_actor_and_picture_points() {
        use crate::scene::pictures::PictureCommand;
        use crate::script::capabilities::{StoryEffect, compile_story_bytecode};
        use crate::script::story::{StoryRuntime, StoryRuntimeEvent};

        let code = compile_story_bytecode(
            "canvas720.hks",
            "char(\"alice\").pose(\"smile\").at(.rel(75, 25)).show().time(0ms)\nscene.picture(\"bg\", \"sky\").at(.pos(320, -180)).time(0ms)\n",
        ).expect("script compiles");
        let mut runtime = StoryRuntime::new(code).expect("runtime");
        runtime.set_canvas_size([1280.0, 720.0]);
        let mut actor_pos = None;
        let mut pic_pos = None;
        for _ in 0..32 {
            let Some(event) = runtime.step().expect("step") else { break };
            let effect = match event {
                StoryRuntimeEvent::Effect(e) | StoryRuntimeEvent::TaskEffect { effect: e, .. } => e,
                _ => continue,
            };
            match effect {
                StoryEffect::ShowCharacter { position, .. } => actor_pos = Some(position),
                StoryEffect::Picture(PictureCommand::Show { position, .. }) => pic_pos = Some(position),
                _ => {}
            }
        }
        assert_eq!(actor_pos, Some([320.0, -180.0]));
        assert_eq!(pic_pos, Some([75.0, 25.0]));
    }

    #[test]
    fn typed_dispatch_rejects_foreign_and_malformed_geometry() {
        let mut registry = NativeRegistry::<()>::new();
        register(&mut registry);
        let accept = registry.register_fn("accept", NativeEffect::Pure, |_: &mut (), _: Point| Ok(())).unwrap();
        let place = registry.register_fn("place", NativeEffect::Pure, |_: &mut (), _: ActorPlacement| Ok(())).unwrap();
        let manifest = registry.manifest();
        let point_id = manifest.native_enum("Point").unwrap();
        let slot_id = manifest.native_enum("ActorSlot").unwrap();
        let foreign_id = registry.define_type("ForeignPoint");
        let mut foreign = NativeRegistry::<()>::new();
        foreign.define_type("Earlier");
        register(&mut foreign);
        let foreign_point_id = foreign.manifest().native_enum("Point").unwrap();
        let call = |builtin, value: Value| BuiltinCall { builtin, receiver: None, arguments: vec![hiraku_script::CallArgument { label: None, value }] };
        assert!(registry.call(&mut (), &call(accept, Point::pos(5.0, 6.0).unwrap().into_hks_typed(point_id))).is_ok());
        assert!(registry.call(&mut (), &call(place, ActorSlot::Right.into_hks_typed(slot_id))).is_ok());
        for builtin in [accept, place] {
            for value in [
                Point::Absolute(5.0, 6.0).into_hks_typed(foreign_id),
                Point::Absolute(5.0, 6.0).into_hks_typed(foreign_point_id),
                Point::Absolute(5.0, 6.0).into_hks_typed(slot_id),
                Value::Typed { type_id: point_id, value: Box::new(Value::Tuple(vec![Value::Symbol("pos".into())])) },
                Point::Absolute(f64::NAN, 6.0).into_hks_typed(point_id),
            ] { assert!(registry.call(&mut (), &call(builtin, value)).is_err()); }
        }
        assert!(registry.call(&mut (), &call(accept, ActorSlot::Right.into_hks_typed(slot_id))).is_err());
    }

    #[test]
    fn native_geometry_names_cannot_be_forged_by_authored_enums() {
        use crate::script::capabilities::compile_story_bytecode;
        for declaration in [
            "enum Point { pos(Float, Float) }",
            "enum ActorSlot { left, center, right }",
            "struct Point {}",
            "type ActorSlot = String",
        ] {
            assert!(compile_story_bytecode("reserved-geometry.hks", declaration).is_err(), "{declaration}");
        }
        for source in [
            "enum OtherSlot { left }\nchar(\"alice\").at(OtherSlot.left)",
            "enum OtherPoint { pos(Float, Float) }\nscene.picture(\"panel\", \"image\").at(OtherPoint.pos(1, 2))",
            "module authored\nenum Point { pos(Float, Float) }\nscene.picture(\"panel\", \"image\").at(Point.pos(1, 2))",
        ] { assert!(compile_story_bytecode("foreign-geometry.hks", source).is_err(), "{source}"); }
    }
}
