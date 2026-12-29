//! 5-Tier deterministic [`PropertyDrawerRegistry`] (Astra Architecture Review §9.1, §10.2).
//!
//! Resolution precedence:
//! 1. **`CustomDrawerId`** (`UiMeta::custom_drawer` when registered via [`PropertyDrawerRegistry::register_custom_drawer`])
//!    — if `custom_drawer` is declared by an external plugin but **not** registered in this host,
//!    dispatches straight to **Tier 5** safe read-only fallback so plugin source is never flattened!
//! 2. **`(ValueDomain, PropertySubType)` Semantic Drawers**:
//!    - `ColorSrgb` / `ColorLinear { hdr }` (`Byte255`, `Float01`, `HexString`, per-channel `fx` locks)
//!    - Single-row `AssetPath` / `CatalogSymbol` / `ScopedCatalog` picker
//!    - `DurationSec`, spatial `VecN` (`Vec2Position`, `Vec2Size` with aspect lock, `Vec2Scale`,
//!      `Vec3Position`, `Vec3EulerDeg`, `RectEdges4`), `Easing`, `MarkupText`, and unit scalars.
//! 3. **`ValueDomain` Atomic Drawers** (`Bool`, `Int`, `Float`, `String`, unit `Enum`).
//! 4. **Structural Recursive Drawers** (`Struct`, `List`, `Map`, `Optional`, `Union`, payload `Enum`).
//! 5. **Tier-5 Safe Read-Only / Jump-to-Source Fallback** (unregistered plugin custom drawers,
//!    unresolved schema references, or complex uneditable expressions).

use std::collections::BTreeMap;
use std::sync::Arc;

use bevy::prelude::*;
use hiraku_schema::{
    AssetKind, CatalogDomain, ColorEncoding, DimensionConstraints, DurationSyntax, EnumSchemaRef,
    EnumVariantSchema, PropertySchema, PropertySubType, ScalarKind, ScopedCatalogQuery,
    StructSchemaRef, ValueDomain,
};

use crate::model::universal_inspector::{PropertySnapshot, ReadValue};

use super::context::{
    SchemaCatalog, UniversalCatalogResolver, UniversalControlBinding, UniversalRowSpec,
};
use super::drawers::{
    atomic::mount_or_reconcile_atomic_drawer,
    color::mount_or_reconcile_color_drawer,
    dimension::mount_or_reconcile_dimension_drawer,
    fallback::mount_or_reconcile_tier5_fallback,
    picker::mount_or_reconcile_catalog_picker_drawer,
    semantic::{
        mount_or_reconcile_duration_drawer, mount_or_reconcile_easing_drawer,
        mount_or_reconcile_markup_text_drawer, mount_or_reconcile_unit_scalar_drawer,
        mount_or_reconcile_vec_semantic_drawer,
    },
    structural::mount_or_reconcile_structural_drawer,
};

/// Spatial or geometric semantic variant for [`SemanticDrawerKind::VecN`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VecSemanticKind {
    Vec2Position,
    Vec2Size,
    Vec2Scale,
    Vec3Position,
    Vec3EulerDeg,
    RectEdges4,
}

/// Tier-2 `(ValueDomain, PropertySubType)` semantic drawer descriptor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SemanticDrawerKind {
    Color {
        linear: bool,
        hdr: bool,
        alpha: bool,
        encoding: ColorEncoding,
    },
    AssetPicker(AssetKind),
    CatalogPicker(CatalogDomain),
    ScopedCatalogPicker(ScopedCatalogQuery),
    Duration {
        literal_syntax: DurationSyntax,
    },
    VecN {
        kind: VecSemanticKind,
        scalar: ScalarKind,
    },
    Easing,
    MarkupText,
    UnitScalar,
    Dimension {
        constraints: DimensionConstraints,
        optional: bool,
    },
}

/// Tier-3 `ValueDomain` atomic drawer descriptor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AtomicDrawerKind {
    Bool,
    Int,
    Float,
    String,
    UnitEnum(EnumSchemaRef),
    PlainVecN { dim: u8, scalar: ScalarKind },
}

/// Tier-4 recursive structural drawer descriptor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StructuralDrawerKind {
    Struct(StructSchemaRef),
    List,
    Map,
    Optional,
    Union,
    PayloadEnum(EnumSchemaRef),
}

/// Reason why a property routed to Tier-5 safe read-only / Jump-to-Source fallback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FallbackReason {
    /// `UiMeta::custom_drawer` requested a custom drawer ID not registered in the host editor.
    UnregisteredCustomDrawer(String),
    /// Referenced `StructSchemaRef` or `EnumSchemaRef` is missing from loaded schema bundles.
    UnresolvedSchema(String),
    /// Source contains a complex or uneditable construct that cannot be safely rewritten in-place.
    ComplexUneditableExpression(String),
}

/// Resolved 5-tier dispatch classification for a `(PropertySchema, PropertySnapshot)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DrawerTier {
    Tier1Custom(String),
    Tier2Semantic(SemanticDrawerKind),
    Tier3Atomic(AtomicDrawerKind),
    Tier4Structural(StructuralDrawerKind),
    Tier5SafeFallback(FallbackReason),
}

impl DrawerTier {
    /// Returns the 1-based tier number (`1..=5`).
    pub const fn tier_number(&self) -> u8 {
        match self {
            Self::Tier1Custom(_) => 1,
            Self::Tier2Semantic(_) => 2,
            Self::Tier3Atomic(_) => 3,
            Self::Tier4Structural(_) => 4,
            Self::Tier5SafeFallback(_) => 5,
        }
    }
}

/// Shared execution context passed to every drawer during mount and in-place reconciliation.
pub struct DrawerMountContext<'a> {
    pub form_root: Entity,
    pub controls_enabled: bool,
    pub schemas: &'a SchemaCatalog,
    pub catalog: &'a UniversalCatalogResolver,
    pub registry: &'a PropertyDrawerRegistry,
}

/// Pluggable Tier-1 custom property drawer implementation registered by ID (`UiMeta::custom_drawer`).
pub trait CustomPropertyDrawer: Send + Sync + 'static {
    fn mount_or_reconcile(
        &self,
        world: &mut World,
        slot: Entity,
        spec: &UniversalRowSpec,
        binding: &UniversalControlBinding,
        ctx: &mut DrawerMountContext<'_>,
    );
}

impl<F> CustomPropertyDrawer for F
where
    F: Fn(
            &mut World,
            Entity,
            &UniversalRowSpec,
            &UniversalControlBinding,
            &mut DrawerMountContext<'_>,
        ) + Send
        + Sync
        + 'static,
{
    fn mount_or_reconcile(
        &self,
        world: &mut World,
        slot: Entity,
        spec: &UniversalRowSpec,
        binding: &UniversalControlBinding,
        ctx: &mut DrawerMountContext<'_>,
    ) {
        (self)(world, slot, spec, binding, ctx);
    }
}

/// Deterministic 5-tier property drawer registry (`Astra §9.1`).
#[derive(Resource, Clone, Default)]
pub struct PropertyDrawerRegistry {
    custom_drawers: BTreeMap<String, Arc<dyn CustomPropertyDrawer>>,
}

impl std::fmt::Debug for PropertyDrawerRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PropertyDrawerRegistry")
            .field(
                "registered_custom_drawers",
                &self.custom_drawers.keys().collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl PropertyDrawerRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a Tier-1 custom drawer implementation for `custom_drawer_id`.
    pub fn register_custom_drawer<D: CustomPropertyDrawer>(
        &mut self,
        custom_drawer_id: impl Into<String>,
        drawer: D,
    ) -> &mut Self {
        self.custom_drawers
            .insert(custom_drawer_id.into(), Arc::new(drawer));
        self
    }

    pub fn has_custom_drawer(&self, custom_drawer_id: &str) -> bool {
        self.custom_drawers.contains_key(custom_drawer_id)
    }

    /// Deterministically resolves the [`DrawerTier`] (`1..=5`) for `(schema, snapshot)`.
    pub fn resolve(
        &self,
        schema: &PropertySchema,
        snapshot: &PropertySnapshot,
        schemas: &SchemaCatalog,
    ) -> DrawerTier {
        // Tier 1 (or Tier 5 if an unknown plugin custom_drawer ID was requested).
        if let Some(custom_id) = &schema.meta.custom_drawer {
            let trimmed = custom_id.trim();
            if !trimmed.is_empty() {
                if self.custom_drawers.contains_key(trimmed) {
                    return DrawerTier::Tier1Custom(trimmed.to_owned());
                }
                return DrawerTier::Tier5SafeFallback(FallbackReason::UnregisteredCustomDrawer(
                    trimmed.to_owned(),
                ));
            }
        }

        // Guard complex uneditable expressions (`!can_write` + `ReadValue::Invalid` or explicit lock)
        // so we never destructively flatten or overwrite raw script expressions!
        if !snapshot.capabilities.can_write
            && let ReadValue::Invalid { raw_text, message } = &snapshot.value
            && !raw_text.trim().is_empty()
        {
            let reason = snapshot
                .capabilities
                .read_only_reason
                .clone()
                .unwrap_or_else(|| message.clone());
            return DrawerTier::Tier5SafeFallback(FallbackReason::ComplexUneditableExpression(
                reason,
            ));
        }

        // Tier 2: `(ValueDomain, PropertySubType)` semantic match.
        if let Some(semantic) = resolve_tier2_semantic(&schema.domain, &schema.subtype) {
            return DrawerTier::Tier2Semantic(semantic);
        }

        // Tier 3: `ValueDomain` atomic match.
        match &schema.domain {
            ValueDomain::Bool => return DrawerTier::Tier3Atomic(AtomicDrawerKind::Bool),
            ValueDomain::Int => return DrawerTier::Tier3Atomic(AtomicDrawerKind::Int),
            ValueDomain::Float => return DrawerTier::Tier3Atomic(AtomicDrawerKind::Float),
            ValueDomain::String => return DrawerTier::Tier3Atomic(AtomicDrawerKind::String),
            ValueDomain::VecN { dim, scalar } => {
                return DrawerTier::Tier3Atomic(AtomicDrawerKind::PlainVecN {
                    dim: *dim,
                    scalar: *scalar,
                });
            }
            ValueDomain::Color => {
                return DrawerTier::Tier2Semantic(SemanticDrawerKind::Color {
                    linear: false,
                    hdr: false,
                    alpha: true,
                    encoding: ColorEncoding::Float01,
                });
            }
            ValueDomain::Enum(enum_ref) => match schemas.resolve_enum(enum_ref) {
                Some(es) if es.variants.iter().all(EnumVariantSchema::is_unit) => {
                    return DrawerTier::Tier3Atomic(AtomicDrawerKind::UnitEnum(enum_ref.clone()));
                }
                Some(_) => {
                    return DrawerTier::Tier4Structural(StructuralDrawerKind::PayloadEnum(
                        enum_ref.clone(),
                    ));
                }
                None => {
                    return DrawerTier::Tier5SafeFallback(FallbackReason::UnresolvedSchema(
                        enum_ref.0.clone(),
                    ));
                }
            },
            _ => {}
        }

        // Tier 4: Structural recursive match (falling back to Tier 5 if referenced schema is missing).
        match &schema.domain {
            ValueDomain::Struct(struct_ref) => {
                if schemas.resolve_struct(struct_ref).is_some() {
                    DrawerTier::Tier4Structural(StructuralDrawerKind::Struct(struct_ref.clone()))
                } else {
                    DrawerTier::Tier5SafeFallback(FallbackReason::UnresolvedSchema(
                        struct_ref.0.clone(),
                    ))
                }
            }
            ValueDomain::List { .. } => DrawerTier::Tier4Structural(StructuralDrawerKind::List),
            ValueDomain::Map { .. } => DrawerTier::Tier4Structural(StructuralDrawerKind::Map),
            ValueDomain::Optional(_) => DrawerTier::Tier4Structural(StructuralDrawerKind::Optional),
            ValueDomain::Union { .. } => DrawerTier::Tier4Structural(StructuralDrawerKind::Union),
            _ => DrawerTier::Tier5SafeFallback(FallbackReason::ComplexUneditableExpression(
                "Unsupported value domain".into(),
            )),
        }
    }

    /// Mounts or reconciles the resolved [`DrawerTier`] inside `slot`.
    pub fn mount_or_reconcile_value_slot(
        &self,
        world: &mut World,
        slot: Entity,
        tier: &DrawerTier,
        spec: &UniversalRowSpec,
        binding: &UniversalControlBinding,
        ctx: &mut DrawerMountContext<'_>,
    ) {
        match tier {
            DrawerTier::Tier1Custom(id) => {
                if let Some(custom) = self.custom_drawers.get(id) {
                    custom.mount_or_reconcile(world, slot, spec, binding, ctx);
                } else {
                    mount_or_reconcile_tier5_fallback(
                        world,
                        slot,
                        &FallbackReason::UnregisteredCustomDrawer(id.clone()),
                        spec,
                        binding,
                    );
                }
            }
            DrawerTier::Tier2Semantic(kind) => match kind {
                SemanticDrawerKind::Color {
                    linear,
                    hdr,
                    alpha,
                    encoding,
                } => mount_or_reconcile_color_drawer(
                    world,
                    slot,
                    *linear,
                    *hdr,
                    *alpha,
                    *encoding,
                    spec,
                    binding,
                    ctx,
                ),
                SemanticDrawerKind::AssetPicker(_)
                | SemanticDrawerKind::CatalogPicker(_)
                | SemanticDrawerKind::ScopedCatalogPicker(_) => {
                    mount_or_reconcile_catalog_picker_drawer(world, slot, spec, binding, ctx);
                }
                SemanticDrawerKind::Duration { literal_syntax } => {
                    mount_or_reconcile_duration_drawer(
                        world,
                        slot,
                        *literal_syntax,
                        spec,
                        binding,
                        ctx,
                    );
                }
                SemanticDrawerKind::VecN {
                    kind: vec_kind,
                    scalar,
                } => {
                    mount_or_reconcile_vec_semantic_drawer(
                        world, slot, *vec_kind, *scalar, spec, binding, ctx,
                    );
                }
                SemanticDrawerKind::Easing => {
                    mount_or_reconcile_easing_drawer(world, slot, spec, binding, ctx);
                }
                SemanticDrawerKind::MarkupText => {
                    mount_or_reconcile_markup_text_drawer(world, slot, spec, binding, ctx);
                }
                SemanticDrawerKind::UnitScalar => {
                    mount_or_reconcile_unit_scalar_drawer(world, slot, spec, binding, ctx);
                }
                SemanticDrawerKind::Dimension {
                    constraints,
                    optional,
                } => {
                    mount_or_reconcile_dimension_drawer(
                        world,
                        slot,
                        *constraints,
                        *optional,
                        spec,
                        binding,
                        ctx.controls_enabled,
                    );
                }
            },
            DrawerTier::Tier3Atomic(kind) => {
                mount_or_reconcile_atomic_drawer(world, slot, kind, spec, binding, ctx);
            }
            DrawerTier::Tier4Structural(kind) => {
                mount_or_reconcile_structural_drawer(world, slot, kind, spec, binding, ctx);
            }
            DrawerTier::Tier5SafeFallback(reason) => {
                mount_or_reconcile_tier5_fallback(world, slot, reason, spec, binding);
            }
        }
    }
}

fn resolve_tier2_semantic(
    domain: &ValueDomain,
    subtype: &PropertySubType,
) -> Option<SemanticDrawerKind> {
    match (domain, subtype) {
        (ValueDomain::Color, PropertySubType::ColorSrgb { alpha, encoding })
        | (
            ValueDomain::String,
            PropertySubType::ColorSrgb {
                alpha,
                encoding: encoding @ ColorEncoding::HexString,
            },
        ) => Some(SemanticDrawerKind::Color {
            linear: false,
            hdr: false,
            alpha: *alpha,
            encoding: *encoding,
        }),
        (ValueDomain::Color, PropertySubType::ColorLinear { alpha, hdr, encoding })
        | (
            ValueDomain::String,
            PropertySubType::ColorLinear {
                alpha,
                hdr,
                encoding: encoding @ ColorEncoding::HexString,
            },
        ) => Some(SemanticDrawerKind::Color {
            linear: true,
            hdr: *hdr,
            alpha: *alpha,
            encoding: *encoding,
        }),
        (ValueDomain::String, PropertySubType::AssetPath(kind)) => {
            Some(SemanticDrawerKind::AssetPicker(*kind))
        }
        (ValueDomain::String, PropertySubType::CatalogSymbol(cat)) => {
            Some(SemanticDrawerKind::CatalogPicker(cat.clone()))
        }
        (ValueDomain::String, PropertySubType::ScopedCatalog(query)) => {
            Some(SemanticDrawerKind::ScopedCatalogPicker(query.clone()))
        }
        (
            ValueDomain::Float | ValueDomain::Int,
            PropertySubType::DurationSec { literal_syntax },
        ) => Some(SemanticDrawerKind::Duration {
            literal_syntax: *literal_syntax,
        }),
        (ValueDomain::VecN { dim: 2, scalar }, PropertySubType::Vec2Position) => {
            Some(SemanticDrawerKind::VecN {
                kind: VecSemanticKind::Vec2Position,
                scalar: *scalar,
            })
        }
        (ValueDomain::VecN { dim: 2, scalar }, PropertySubType::Vec2Size) => {
            Some(SemanticDrawerKind::VecN {
                kind: VecSemanticKind::Vec2Size,
                scalar: *scalar,
            })
        }
        (ValueDomain::VecN { dim: 2, scalar }, PropertySubType::Vec2Scale) => {
            Some(SemanticDrawerKind::VecN {
                kind: VecSemanticKind::Vec2Scale,
                scalar: *scalar,
            })
        }
        (ValueDomain::VecN { dim: 3, scalar }, PropertySubType::Vec3Position) => {
            Some(SemanticDrawerKind::VecN {
                kind: VecSemanticKind::Vec3Position,
                scalar: *scalar,
            })
        }
        (ValueDomain::VecN { dim: 3, scalar }, PropertySubType::Vec3EulerDeg) => {
            Some(SemanticDrawerKind::VecN {
                kind: VecSemanticKind::Vec3EulerDeg,
                scalar: *scalar,
            })
        }
        (ValueDomain::VecN { dim: 4, scalar }, PropertySubType::RectEdges4) => {
            Some(SemanticDrawerKind::VecN {
                kind: VecSemanticKind::RectEdges4,
                scalar: *scalar,
            })
        }
        (ValueDomain::Enum(_) | ValueDomain::String, PropertySubType::Easing) => {
            Some(SemanticDrawerKind::Easing)
        }
        (ValueDomain::String, PropertySubType::MarkupText) => {
            Some(SemanticDrawerKind::MarkupText)
        }
        (ValueDomain::Dimension, PropertySubType::Dimension(constraints)) => {
            Some(SemanticDrawerKind::Dimension {
                constraints: *constraints,
                optional: false,
            })
        }
        (ValueDomain::Dimension, _) => Some(SemanticDrawerKind::Dimension {
            constraints: DimensionConstraints::size(),
            optional: false,
        }),
        (ValueDomain::Optional(inner), _) if matches!(inner.domain, ValueDomain::Dimension) => {
            let constraints = match (&inner.subtype, subtype) {
                (PropertySubType::Dimension(c), _) | (_, PropertySubType::Dimension(c)) => *c,
                _ => DimensionConstraints::size(),
            };
            Some(SemanticDrawerKind::Dimension {
                constraints,
                optional: true,
            })
        }
        (
            ValueDomain::Float | ValueDomain::Int,
            PropertySubType::Factor
            | PropertySubType::Percentage
            | PropertySubType::AngleDeg
            | PropertySubType::Pixel
            | PropertySubType::Multiplier,
        ) => Some(SemanticDrawerKind::UnitScalar),
        _ => None,
    }
}
