use bevy::render::{render_resource::*, renderer::RenderContext, view::ViewTarget};

/// An exact GPU copy of the current resolved world view. The caller selects
/// the graph boundary and owns its lifetime. No CPU transfer or color conversion.
pub(crate) struct FrozenStage(Texture);

impl FrozenStage {
    pub(crate) fn capture(target: &ViewTarget, ctx: &mut RenderContext) -> Result<Self, &'static str> {
        let src = target.main_texture();
        if !src.usage().contains(TextureUsages::COPY_SRC | TextureUsages::COPY_DST) {
            return Err("stage target does not support composition capture and hold");
        }
        let texture = ctx.render_device().create_texture(&TextureDescriptor {
            label: Some("hiraku_frozen_stage"),
            size: src.size(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: src.format(),
            usage: TextureUsages::COPY_SRC | TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let frozen = Self(texture);
        frozen.copy_from(target, ctx)?;
        Ok(frozen)
    }

    pub(super) fn copy_from(&self, target: &ViewTarget, ctx: &mut RenderContext) -> Result<(), &'static str> {
        self.check_target(target)?;
        let src = target.main_texture();
        if !src.usage().contains(TextureUsages::COPY_SRC) {
            return Err("stage target cannot retain its last composited frame");
        }
        ctx.command_encoder().copy_texture_to_texture(src.as_image_copy(), self.0.as_image_copy(), src.size());
        Ok(())
    }

    pub(super) fn view(&self) -> TextureView {
        self.0.create_view(&TextureViewDescriptor::default())
    }

    pub(super) fn check_target(&self, target: &ViewTarget) -> Result<(), &'static str> {
        let dst = target.main_texture();
        if dst.size() != self.0.size() || dst.format() != self.0.format() {
            Err("stage target changed size or format while frozen")
        } else if !dst.usage().contains(TextureUsages::COPY_DST) {
            Err("stage target does not support composition hold")
        } else {
            Ok(())
        }
    }

    pub(crate) fn hold(&self, target: &ViewTarget, ctx: &mut RenderContext) -> Result<(), &'static str> {
        self.check_target(target)?;
        ctx.command_encoder().copy_texture_to_texture(
            self.0.as_image_copy(), target.main_texture().as_image_copy(), self.0.size(),
        );
        Ok(())
    }
}
