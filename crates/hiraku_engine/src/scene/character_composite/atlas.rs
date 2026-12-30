//! Per-character, transient packing of loose part images. Save state keeps
//! source parts, never generated atlas coordinates or GPU asset handles.
use super::source::AtlasSource;
use bevy::asset::RenderAssetUsages;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy::{image::TextureAtlasBuilder, prelude::*};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SourceId {
    Render(AssetId<Image>),
    Cpu(AssetId<AtlasSource>),
}
impl From<AssetId<Image>> for SourceId {
    fn from(id: AssetId<Image>) -> Self {
        Self::Render(id)
    }
}
impl SourceId {
    pub(crate) fn get<'a>(
        self,
        images: &'a Assets<Image>,
        sources: Option<&'a Assets<AtlasSource>>,
    ) -> Option<&'a Image> {
        match self {
            Self::Render(id) => images.get(id),
            Self::Cpu(id) => sources?.get(id).map(|s| &s.0),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Region {
    pub(crate) image: SourceId,
    pub(crate) rect: URect,
}

/// Cap speculative historical expression caching so a character atlas stays
/// bounded (`<= 2048x2048`, ~16 MiB RGBA8) instead of accumulating every seen
/// pose up to `8192x8192` (256 MiB) and stalling GPU uploads on pose swaps.
/// Active `requested` parts that genuinely require more space still fall back
/// to the device texture limit.
const MAX_CACHE_DIMENSION: u32 = 2048;
const MAX_CACHE_AREA: u64 = (MAX_CACHE_DIMENSION as u64) * (MAX_CACHE_DIMENSION as u64);
const MAX_CACHED_EXTRA_PARTS: usize = 16;

#[derive(Default)]
pub(super) struct PackedAtlas {
    image: Option<Handle<Image>>,
    regions: Vec<Region>,
    rects: Vec<URect>,
    last_used: Vec<u64>,
    use_clock: u64,
    dirty: bool,
}

fn padded_size(region: Region) -> (u64, u64) {
    (
        u64::from(region.rect.width()) + 2,
        u64::from(region.rect.height()) + 2,
    )
}

/// Necessary geometric condition for two unrotated padded tiles to coexist
/// inside a square texture of dimension `dim`.
fn can_coexist_in_square(a: Region, b: Region, dim: u64) -> bool {
    let (aw, ah) = padded_size(a);
    let (bw, bh) = padded_size(b);
    aw + bw <= dim || ah + bh <= dim
}

impl PackedAtlas {
    pub(crate) fn invalidate(&mut self, changed: &[AssetId<Image>]) {
        self.dirty |= self
            .regions
            .iter()
            .any(|r| matches!(r.image, SourceId::Render(id) if changed.contains(&id)));
    }
    pub(crate) fn invalidate_sources(&mut self, changed: &[AssetId<AtlasSource>]) {
        self.dirty |= self
            .regions
            .iter()
            .any(|r| matches!(r.image, SourceId::Cpu(id) if changed.contains(&id)));
    }
    #[cfg(test)]
    pub(crate) fn resolve(
        &mut self,
        requested: &[Region],
        images: &mut Assets<Image>,
        limit: u32,
    ) -> Result<(Handle<Image>, Vec<URect>), String> {
        self.resolve_with_sources(requested, images, limit, None)
    }

    pub(crate) fn resolve_with_sources(
        &mut self,
        requested: &[Region],
        images: &mut Assets<Image>,
        limit: u32,
        sources: Option<&Assets<AtlasSource>>,
    ) -> Result<(Handle<Image>, Vec<URect>), String> {
        let cached = !self.dirty
            && self.image.as_ref().is_some_and(|h| images.contains(h))
            && requested.iter().all(|r| self.regions.contains(r));
        if cached {
            self.use_clock = self.use_clock.saturating_add(1);
            let tick = self.use_clock;
            let rects = requested
                .iter()
                .map(|r| {
                    let idx = self
                        .regions
                        .iter()
                        .position(|stored| stored == r)
                        .expect("packed requested region");
                    self.last_used[idx] = tick;
                    self.rects[idx]
                })
                .collect();
            return Ok((self.image.clone().expect("packed image"), rects));
        }

        let limit = limit.min(8192);
        let cache_limit = limit.min(MAX_CACHE_DIMENSION);
        let cache_area_budget =
            (u64::from(cache_limit) * u64::from(cache_limit)).min(MAX_CACHE_AREA);

        let mut requested_unique = Vec::with_capacity(requested.len());
        let mut requested_area = 0u64;
        let mut requested_fits_cache = true;
        for &region in requested {
            if !requested_unique.contains(&region) {
                let (w, h) = padded_size(region);
                if w > u64::from(cache_limit) || h > u64::from(cache_limit) {
                    requested_fits_cache = false;
                }
                requested_area = requested_area.saturating_add(w * h);
                requested_unique.push(region);
            }
        }
        if requested_area > cache_area_budget {
            requested_fits_cache = false;
        }

        // Pack all active requested parts, plus at most a small LRU-bounded
        // set of resident historical parts that fit within `cache_limit`
        // (`<= 2048x2048`). Never hold source handles alive merely because
        // they once appeared in this atlas.
        let mut regions = requested_unique.clone();
        let mut prior_ticks = vec![0u64; requested_unique.len()];
        if requested_fits_cache {
            let mut historical = self
                .regions
                .iter()
                .copied()
                .zip(self.last_used.iter().copied())
                .filter(|(r, _)| {
                    !requested_unique.contains(r) && r.image.get(images, sources).is_some()
                })
                .collect::<Vec<_>>();
            historical.sort_by(|a, b| b.1.cmp(&a.1));

            let mut total_area = requested_area;
            let mut kept_extra = 0usize;
            for (region, last_tick) in historical {
                if kept_extra >= MAX_CACHED_EXTRA_PARTS {
                    break;
                }
                let (w, h) = padded_size(region);
                if w > u64::from(cache_limit) || h > u64::from(cache_limit) {
                    continue;
                }
                if !requested_unique
                    .iter()
                    .all(|active| can_coexist_in_square(region, *active, u64::from(cache_limit)))
                {
                    continue;
                }
                let area = w * h;
                if total_area.saturating_add(area) > cache_area_budget {
                    continue;
                }
                total_area += area;
                kept_extra += 1;
                regions.push(region);
                prior_ticks.push(last_tick);
            }
        }

        let pack_limit = if regions.len() > requested_unique.len() {
            cache_limit
        } else {
            limit
        };
        let built = pack(&regions, images, pack_limit, sources);
        let (layout, image) = match built {
            Ok(value) => value,
            Err(_) if regions.len() > requested_unique.len() => {
                // Old expressions are a cache, not a reason to reject or
                // inflate a current expression beyond the bounded budget.
                regions.truncate(requested_unique.len());
                prior_ticks.truncate(requested_unique.len());
                pack(&regions, images, limit, sources)?
            }
            Err(error) => return Err(error),
        };
        let rects = layout
            .textures
            .iter()
            .map(|r| URect::from_corners(r.min + UVec2::ONE, r.max - UVec2::ONE))
            .collect();
        // Publish only after every source is valid and the full pack succeeds.
        self.use_clock = self.use_clock.saturating_add(1);
        let tick = self.use_clock;
        for t in &mut prior_ticks[..requested_unique.len()] {
            *t = tick;
        }
        self.image = Some(images.add(image));
        self.regions = regions;
        self.rects = rects;
        self.last_used = prior_ticks;
        self.dirty = false;

        let rects = requested
            .iter()
            .map(|r| {
                self.rects[self
                    .regions
                    .iter()
                    .position(|stored| stored == r)
                    .expect("packed requested region")]
            })
            .collect();
        Ok((self.image.clone().expect("packed image"), rects))
    }
}

fn pack(
    regions: &[Region],
    images: &Assets<Image>,
    limit: u32,
    sources: Option<&Assets<AtlasSource>>,
) -> Result<(TextureAtlasLayout, Image), String> {
    let mut area = 0u64;
    for r in regions {
        let width = u64::from(r.rect.width()) + 2;
        let height = u64::from(r.rect.height()) + 2;
        if width > u64::from(limit) || height > u64::from(limit) {
            return Err(format!(
                "character part exceeds the {limit}px runtime atlas limit"
            ));
        }
        area += width * height;
        if area > u64::from(limit) * u64::from(limit) {
            return Err("character parts exceed the runtime atlas area budget".into());
        }
    }
    let tiles = regions
        .iter()
        .map(|r| {
            let image = r
                .image
                .get(images, sources)
                .ok_or("character atlas source is still loading")?;
            crop_with_gutter(*r, image)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut builder = TextureAtlasBuilder::default();
    builder
        .initial_size(UVec2::splat(256.min(limit)))
        .max_size(UVec2::splat(limit))
        .format(TextureFormat::Rgba8UnormSrgb)
        .auto_format_conversion(true);
    for tile in &tiles {
        builder.add_texture(None, tile);
    }
    let (layout, _, mut image) = builder
        .build()
        .map_err(|e| format!("cannot pack character parts: {e}"))?;
    image.asset_usage = RenderAssetUsages::RENDER_WORLD;
    Ok((layout, image))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(pixel: [u8; 4]) -> Image {
        Image::new_fill(
            Extent3d {
                width: 2,
                height: 2,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            &pixel,
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::default(),
        )
    }

    fn pixel(image: &Image, point: UVec2) -> &[u8] {
        let offset = (point.y as usize * image.width() as usize + point.x as usize) * 4;
        &image.data.as_ref().expect("CPU pixels")[offset..offset + 4]
    }

    #[test]
    fn packs_cpu_source_after_render_extraction() {
        let mut images = Assets::<Image>::default();
        let mut sources = Assets::<AtlasSource>::default();
        let original = image([40, 80, 120, 160]);
        let source = sources.add(AtlasSource(original.clone()));
        let mut extracted = original;
        extracted.data = None;
        let alice = images.add(extracted);
        let region = Region {
            image: SourceId::Cpu(source.id()),
            rect: URect::new(0, 0, 2, 2),
        };
        let mut cache = PackedAtlas::default();
        let (atlas, rects) = cache
            .resolve_with_sources(&[region], &mut images, 256, Some(&sources))
            .expect("CPU-only asset supplies pixels after render extraction");
        assert_eq!(
            pixel(images.get(&atlas).expect("packed atlas"), rects[0].min),
            &[40, 80, 120, 160]
        );
        assert!(images.get(&alice).expect("render metadata").data.is_none());
    }

    #[test]
    fn packs_pixels_and_gutters_without_changing_color_or_alpha() {
        let mut images = Assets::<Image>::default();
        let alice = images.add(image([64, 128, 192, 90]));
        let bob = images.add(image([255, 30, 0, 255]));
        let regions = [
            Region {
                image: alice.id().into(),
                rect: URect::new(0, 0, 2, 2),
            },
            Region {
                image: bob.id().into(),
                rect: URect::new(1, 0, 2, 2),
            },
        ];
        let mut cache = PackedAtlas::default();
        let (atlas, rects) = cache
            .resolve(&regions, &mut images, 256)
            .expect("pack loose parts");
        let packed = images.get(&atlas).expect("atlas image");
        assert_eq!(
            packed.texture_descriptor.format,
            TextureFormat::Rgba8UnormSrgb
        );
        assert_eq!(rects[1].size(), UVec2::new(1, 2));
        assert_eq!(pixel(packed, rects[0].min), &[64, 128, 192, 90]);
        assert_eq!(
            pixel(packed, rects[0].min - UVec2::ONE),
            &[64, 128, 192, 90]
        );
        assert_eq!(pixel(packed, rects[1].min), &[255, 30, 0, 255]);
        let (same, reused) = cache
            .resolve(&[regions[1], regions[0]], &mut images, 256)
            .expect("reuse");
        assert_eq!(same, atlas);
        assert_eq!(reused, [rects[1], rects[0]]);
    }

    #[test]
    fn atlas_builder_converts_gray_alpha_only_when_packing() {
        let mut images = Assets::<Image>::default();
        let alice = images.add(Image::new_fill(
            Extent3d {
                width: 2,
                height: 2,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            &[128, 96],
            TextureFormat::Rg8Unorm,
            default(),
        ));
        let bob = images.add(image([10, 20, 30, 255]));
        let regions = [
            Region {
                image: alice.id().into(),
                rect: URect::new(0, 0, 2, 2),
            },
            Region {
                image: bob.id().into(),
                rect: URect::new(0, 0, 2, 2),
            },
        ];
        let (atlas, rects) = PackedAtlas::default()
            .resolve(&regions, &mut images, 256)
            .expect("pack mixed formats");
        assert_eq!(
            pixel(images.get(&atlas).expect("atlas"), rects[0].min),
            &[128, 128, 128, 96]
        );
        let original = images.get(&alice).expect("source unchanged");
        assert_eq!(original.texture_descriptor.format, TextureFormat::Rg8Unorm);
        assert_eq!(original.data.as_ref().expect("source pixels").len(), 8);
    }

    #[test]
    fn cache_evicts_unused_expression_when_only_current_parts_fit() {
        let mut images = Assets::<Image>::default();
        let alice = images.add(image([10; 4]));
        let bob = images.add(image([20; 4]));
        let a = Region {
            image: alice.id().into(),
            rect: URect::new(0, 0, 2, 2),
        };
        let b = Region {
            image: bob.id().into(),
            rect: a.rect,
        };
        let mut cache = PackedAtlas::default();
        cache
            .resolve(&[a], &mut images, 4)
            .expect("one padded tile fits");
        cache
            .resolve(&[b], &mut images, 4)
            .expect("evict old expression to fit current one");
        assert_eq!(cache.regions, vec![b]);
    }

    #[test]
    fn failed_rebuild_keeps_previous_atlas_and_limits_are_checked_before_copying() {
        let mut images = Assets::<Image>::default();
        let alice = images.add(image([255; 4]));
        let a = Region {
            image: alice.id().into(),
            rect: URect::new(0, 0, 2, 2),
        };
        let mut cache = PackedAtlas::default();
        let first = cache.resolve(&[a], &mut images, 256).expect("first").0;
        let oversized = Region {
            rect: URect::new(0, 0, 8192, 8192),
            ..a
        };
        assert!(cache.resolve(&[oversized], &mut images, 8192).is_err());
        assert_eq!(
            cache
                .resolve(&[a], &mut images, 256)
                .expect("previous atlas survives")
                .0,
            first
        );
    }

    fn sized_image(width: u32, height: u32, pixel: [u8; 4]) -> Image {
        Image::new_fill(
            Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            &pixel,
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::default(),
        )
    }

    #[test]
    fn atlas_stays_bounded_across_many_distinct_poses_and_hits_fast_path() {
        let mut images = Assets::<Image>::default();
        let mut cache = PackedAtlas::default();

        // Simulate 24 distinct large body poses (1200x1200) paired with small
        // eye expressions (128x64) under an 8192px device limit. Two 1200x1200
        // bodies cannot coexist in a 2048x2048 cache atlas, so old bodies must
        // be evicted instead of growing the atlas to 4096x4096 / 8192x8192.
        let mut bodies = Vec::new();
        let mut eyes = Vec::new();
        for i in 0..24u8 {
            let body = images.add(sized_image(1200, 1200, [i, 10, 20, 255]));
            let eye = images.add(sized_image(128, 64, [200, i, 40, 255]));
            bodies.push(Region {
                image: body.id().into(),
                rect: URect::new(0, 0, 1200, 1200),
            });
            eyes.push(Region {
                image: eye.id().into(),
                rect: URect::new(0, 0, 128, 64),
            });
        }

        let mut last_handle = None;
        for i in 0..24 {
            let requested = [bodies[i], eyes[i]];
            let (atlas, rects) = cache
                .resolve(&requested, &mut images, 8192)
                .expect("pack bounded pose");
            let packed = images.get(&atlas).expect("packed atlas image");
            assert!(
                packed.width() <= MAX_CACHE_DIMENSION && packed.height() <= MAX_CACHE_DIMENSION,
                "atlas grew beyond {MAX_CACHE_DIMENSION}px cap: {}x{}",
                packed.width(),
                packed.height()
            );
            assert!(
                cache.regions.len() <= requested.len() + MAX_CACHED_EXTRA_PARTS,
                "retained regions exceeded LRU cap: {}",
                cache.regions.len()
            );
            assert_eq!(pixel(packed, rects[0].min), &[i as u8, 10, 20, 255]);
            assert_eq!(pixel(packed, rects[1].min), &[200, i as u8, 40, 255]);
            last_handle = Some((atlas, rects));
        }

        // Fast-path: resolving the same parts again must reuse the exact handle
        // with zero repack and zero new Image asset insertions.
        let count_before = images.len();
        let (expected_handle, expected_rects) = last_handle.unwrap();
        let (reused_handle, reused_rects) = cache
            .resolve(&[bodies[23], eyes[23]], &mut images, 8192)
            .expect("fast-path cache hit");
        assert_eq!(reused_handle, expected_handle);
        assert_eq!(reused_rects, expected_rects);
        assert_eq!(images.len(), count_before);

        // Recent small expressions on the same body are retained by LRU and
        // also hit the fast-path without repacking.
        let (reused_eye_handle, _) = cache
            .resolve(&[bodies[23], eyes[22]], &mut images, 8192)
            .expect("recent small eye still cached");
        assert_eq!(reused_eye_handle, expected_handle);
        assert_eq!(images.len(), count_before);
    }

    #[test]
    fn active_parts_requiring_more_than_cache_cap_still_pack_within_device_limit() {
        let mut images = Assets::<Image>::default();
        let a = images.add(sized_image(1500, 1500, [10, 20, 30, 255]));
        let b = images.add(sized_image(1500, 1500, [40, 50, 60, 255]));
        let regions = [
            Region {
                image: a.id().into(),
                rect: URect::new(0, 0, 1500, 1500),
            },
            Region {
                image: b.id().into(),
                rect: URect::new(0, 0, 1500, 1500),
            },
        ];
        let mut cache = PackedAtlas::default();
        let (atlas, rects) = cache
            .resolve(&regions, &mut images, 4096)
            .expect("active parts larger than 2048px cache cap fall back to device limit");
        let packed = images.get(&atlas).expect("packed atlas");
        assert_eq!(pixel(packed, rects[0].min), &[10, 20, 30, 255]);
        assert_eq!(pixel(packed, rects[1].min), &[40, 50, 60, 255]);
    }
}

fn crop_with_gutter(region: Region, image: &Image) -> Result<Image, String> {
    // PNG color parts use this format. Existing single-image atlases (including
    // GPU-compressed images) bypass packing entirely.
    let bytes_per_pixel = match image.texture_descriptor.format {
        TextureFormat::R8Unorm => 1,
        TextureFormat::Rg8Unorm => 2,
        TextureFormat::Rgba8UnormSrgb | TextureFormat::Rgba8Unorm => 4,
        _ => {
            return Err(format!(
                "unsupported loose character part format {:?}",
                image.texture_descriptor.format
            ));
        }
    };
    let data = image
        .data
        .as_ref()
        .ok_or("character part has no CPU pixel data for packing")?;
    let rect = region.rect;
    if rect.min.x >= rect.max.x
        || rect.min.y >= rect.max.y
        || rect.max.x > image.width()
        || rect.max.y > image.height()
    {
        return Err("invalid character part crop".into());
    }
    let width = rect.width() + 2;
    let height = rect.height() + 2;
    let length = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(bytes_per_pixel))
        .ok_or("character atlas tile size overflow")?;
    let mut pixels = vec![0; length];
    for y in 0..height {
        let source_y = rect.min.y + y.saturating_sub(1).min(rect.height() - 1);
        let start =
            (source_y as usize * image.width() as usize + rect.min.x as usize) * bytes_per_pixel;
        let end = start + rect.width() as usize * bytes_per_pixel;
        let source = data
            .get(start..end)
            .ok_or("truncated character pixel data")?;
        let row = &mut pixels[y as usize * width as usize * bytes_per_pixel
            ..(y as usize + 1) * width as usize * bytes_per_pixel];
        row[..bytes_per_pixel].copy_from_slice(&source[..bytes_per_pixel]);
        row[bytes_per_pixel..bytes_per_pixel + source.len()].copy_from_slice(source);
        row[bytes_per_pixel + source.len()..]
            .copy_from_slice(&source[source.len() - bytes_per_pixel..]);
    }
    Ok(Image::new(
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        pixels,
        image.texture_descriptor.format,
        RenderAssetUsages::default(),
    ))
}
