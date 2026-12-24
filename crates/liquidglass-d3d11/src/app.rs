//! In-app glass controls: glass over the application's own scene texture.
//!
//! Unlike the desktop overlay (`liquidglass-backdrop` + [`crate::Overlay`]), here the
//! backdrop is a texture the application rendered itself. There is no capture,
//! no desktop dependency: the caller renders a scene into an offscreen texture,
//! shows it on its window (for example with [`crate::GlassRenderer::blit`]), and
//! this control blurs that scene and blends the glass over the target.
//!
//! All coordinates are physical pixels. The scene texture and the target render
//! target must have the same size.
//!
//! Colour: by default the scene is sRGB-encoded 8-bit and the glass pass writes
//! sRGB-encoded output. [`GlassControl::with_encodings`] selects linear scRGB
//! backdrops and FP16 linear scRGB output (HDR composition), matching
//! [`crate::BackdropEncoding`] and [`crate::OutputEncoding`].

use liquidglass_core::{Material, RoundedRect};
use windows::core::{Error, Result};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11BlendState, ID3D11DepthStencilView, ID3D11Device, ID3D11DeviceContext,
    ID3D11RenderTargetView, ID3D11ShaderResourceView, D3D11_BLEND_DESC, D3D11_BLEND_INV_SRC_ALPHA,
    D3D11_BLEND_ONE, D3D11_BLEND_OP_ADD, D3D11_COLOR_WRITE_ENABLE_ALL,
    D3D11_RENDER_TARGET_BLEND_DESC,
};

use crate::render::{
    backdrop_margin, BackdropEncoding, GlassParams, GlassRenderer, OutputEncoding,
};

/// One glass shape in a batch call ([`GlassControl::draw_batch`] / [`GlassControl::blur_items`]).
#[derive(Clone, Copy)]
pub struct GlassItem<'a> {
    /// Glass shape in scene pixels.
    pub rect: RoundedRect,
    /// Material of this item.
    pub material: &'a Material,
}

impl<'a> GlassItem<'a> {
    /// One glass item with the given shape and material.
    pub fn new(rect: RoundedRect, material: &'a Material) -> Self {
        Self { rect, material }
    }
}

/// Glass composited over an application-owned scene texture.
///
/// Typical frame:
/// 1. Render the scene into an offscreen texture `scene` (`RENDER_TARGET | SHADER_RESOURCE`).
/// 2. `control.blit_scene(context, &scene_srv, &backbuffer_rtv, (w, h))` to show it.
/// 3. `control.draw(context, &scene_srv, &backbuffer_rtv, (w, h), rect, &material)`
///    to blur the part of the scene under `rect` and blend the glass on top.
///
/// When the scene is animated, call `blit_scene` + `draw` every frame. When only the
/// glass moves over a static scene, call `blur_scene` once (or when the scene
/// changes) and `draw_glass` whenever the glass must be redrawn.
///
/// For several controls in the same frame use [`GlassControl::draw_batch`]: it
/// blurs all of their regions with one shared set of blur passes instead of one
/// set per control.
pub struct GlassControl {
    renderer: GlassRenderer,
    blend: ID3D11BlendState,
    width: u32,
    height: u32,
}

impl GlassControl {
    /// `scene_w x scene_h` is the size of the scene texture and of the target.
    pub fn new(device: &ID3D11Device, scene_w: u32, scene_h: u32) -> Result<Self> {
        Self::with_encodings(
            device,
            scene_w,
            scene_h,
            BackdropEncoding::Srgb,
            OutputEncoding::Srgb,
        )
    }

    /// Control for a given scene (backdrop) and target (output) encoding.
    ///
    /// With [`OutputEncoding::Scrgb`] the blur chain is FP16 linear and the glass
    /// pass writes linear scRGB into an FP16 (`R16G16B16A16_FLOAT`) target; use it
    /// for HDR composition, and set `scene_encoding` to [`BackdropEncoding::Linear`]
    /// when the scene texture is an FP16 linear scRGB texture (e.g. rendered from a
    /// linear swap chain). Returns an error if the target cannot be created.
    pub fn with_encodings(
        device: &ID3D11Device,
        scene_w: u32,
        scene_h: u32,
        scene_encoding: BackdropEncoding,
        output_encoding: OutputEncoding,
    ) -> Result<Self> {
        let renderer = GlassRenderer::new_with_encodings(
            device,
            scene_w,
            scene_h,
            scene_encoding,
            output_encoding,
        )?;
        // The glass shader outputs premultiplied alpha; composite it over the scene
        // that is already in the target (dst * (1 - a) + src).
        let rt = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D11_BLEND_ONE,
            DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        let desc = D3D11_BLEND_DESC {
            AlphaToCoverageEnable: false.into(),
            IndependentBlendEnable: false.into(),
            RenderTarget: [rt; 8],
        };
        let mut blend: Option<ID3D11BlendState> = None;
        unsafe { device.CreateBlendState(&desc, Some(&mut blend))? };
        Ok(Self {
            renderer,
            blend: blend.ok_or_else(|| Error::from(E_FAIL))?,
            width: scene_w,
            height: scene_h,
        })
    }

    /// Scene (and target) size this control was built for.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Padded, clipped blur ROI of one glass rect in scene pixels, `[left, top, right, bottom]`.
    fn padded_roi(&self, rect: RoundedRect, material: &Material) -> [i32; 4] {
        let pad = backdrop_margin(material) as i32;
        let max_w = self.width as i32;
        let max_h = self.height as i32;
        [
            ((rect.cx - rect.hw).floor() as i32 - pad).clamp(0, max_w),
            ((rect.cy - rect.hh).floor() as i32 - pad).clamp(0, max_h),
            ((rect.cx + rect.hw).ceil() as i32 + pad).clamp(0, max_w),
            ((rect.cy + rect.hh).ceil() as i32 + pad).clamp(0, max_h),
        ]
    }

    /// Blur the region of `scene_srv` the glass at `rect` can see, so the glass pass
    /// can sample it. `rect` is in scene pixels.
    ///
    /// Unbinds any render targets first: when the scene lives in the same texture
    /// that is currently bound for drawing (the common in-app case), D3D11 does not
    /// allow that texture to be bound as an input at the same time.
    pub fn blur_scene(
        &self,
        context: &ID3D11DeviceContext,
        scene_srv: &ID3D11ShaderResourceView,
        rect: RoundedRect,
        material: &Material,
    ) {
        let r = self.padded_roi(rect, material);
        unsafe { context.OMSetRenderTargets(None, None::<&ID3D11DepthStencilView>) };
        self.renderer.update_blur_roi(
            context,
            scene_srv,
            material.blur,
            [r[0] as u32, r[1] as u32, r[2] as u32, r[3] as u32],
        );
    }

    /// Blur the scene under every item in the batch with one shared blur chain.
    ///
    /// Items whose padded ROIs overlap or touch are merged into one ROI, so a
    /// cluster of nearby controls costs one set of blur passes instead of one set
    /// per control. Disjoint clusters run one blur pass each; none is blurred twice.
    /// `blur_px` is the blur radius (full-resolution pixels) used for the whole
    /// batch; it is a separate parameter because materials in a batch may have
    /// different `blur` values but share a single blur chain.
    pub fn blur_items(
        &self,
        context: &ID3D11DeviceContext,
        scene_srv: &ID3D11ShaderResourceView,
        blur_px: f32,
        items: &[GlassItem<'_>],
    ) {
        if items.is_empty() {
            return;
        }
        unsafe { context.OMSetRenderTargets(None, None::<&ID3D11DepthStencilView>) };
        let rois: Vec<[i32; 4]> = items
            .iter()
            .map(|it| self.padded_roi(it.rect, it.material))
            .filter(|r| r[2] > r[0] && r[3] > r[1])
            .collect();
        for r in merge_rois(rois) {
            self.renderer.update_blur_roi(
                context,
                scene_srv,
                blur_px,
                [r[0] as u32, r[1] as u32, r[2] as u32, r[3] as u32],
            );
        }
    }

    /// Glass pass for every item, in order (painter's order: later items draw on
    /// top), using the blur computed by [`GlassControl::blur_items`].
    pub fn draw_items(
        &self,
        context: &ID3D11DeviceContext,
        target_rtv: &ID3D11RenderTargetView,
        target_size: (u32, u32),
        items: &[GlassItem<'_>],
    ) {
        if items.is_empty() {
            return;
        }
        unsafe { context.OMSetBlendState(Some(&self.blend), None, 0xffff_ffff) };
        for it in items {
            // In-app, target pixels are already scene pixels, so the target origin
            // in backdrop space is (0, 0).
            let params = GlassParams::new(
                it.material,
                [0.0, 0.0],
                it.rect,
                [self.width as f32, self.height as f32],
            );
            self.renderer
                .draw_glass(context, target_rtv, target_size.0, target_size.1, &params);
        }
        unsafe { context.OMSetBlendState(None::<&ID3D11BlendState>, None, 0xffff_ffff) };
    }

    /// Blur once for every item, then blend all of them over `target_rtv`.
    ///
    /// Same requirements as [`GlassControl::draw`]: `target_rtv` already holds the
    /// scene and `target_size` equals the scene size.
    pub fn draw_batch(
        &self,
        context: &ID3D11DeviceContext,
        scene_srv: &ID3D11ShaderResourceView,
        target_rtv: &ID3D11RenderTargetView,
        target_size: (u32, u32),
        blur_px: f32,
        items: &[GlassItem<'_>],
    ) {
        self.blur_items(context, scene_srv, blur_px, items);
        self.draw_items(context, target_rtv, target_size, items);
    }

    /// Copy the scene texture to the target 1:1 (see [`GlassRenderer::blit`]).
    pub fn blit_scene(
        &self,
        context: &ID3D11DeviceContext,
        scene_srv: &ID3D11ShaderResourceView,
        target_rtv: &ID3D11RenderTargetView,
        target_size: (u32, u32),
    ) {
        self.renderer
            .blit(context, scene_srv, target_rtv, target_size.0, target_size.1);
    }

    /// Blur the scene under `rect` and blend the glass over `target_rtv`.
    ///
    /// `target_rtv` must already contain the scene (for example the window back
    /// buffer after [`GlassControl::blit_scene`]) and `target_size` must equal the
    /// scene size. The glass is blended premultiplied over the target, so the scene
    /// stays visible outside the shape and the drop shadow darkens it.
    pub fn draw(
        &self,
        context: &ID3D11DeviceContext,
        scene_srv: &ID3D11ShaderResourceView,
        target_rtv: &ID3D11RenderTargetView,
        target_size: (u32, u32),
        rect: RoundedRect,
        material: &Material,
    ) {
        self.blur_scene(context, scene_srv, rect, material);
        self.draw_glass(context, target_rtv, target_size, rect, material);
    }

    /// Glass pass only, reusing the blur from the last [`GlassControl::blur_scene`].
    ///
    /// Blends premultiplied over `target_rtv`. Does not clear the target, so pixels
    /// outside the glass shape and its shadow keep whatever the target held.
    pub fn draw_glass(
        &self,
        context: &ID3D11DeviceContext,
        target_rtv: &ID3D11RenderTargetView,
        target_size: (u32, u32),
        rect: RoundedRect,
        material: &Material,
    ) {
        // In-app, target pixels are already scene pixels, so the target origin in
        // backdrop space is (0, 0). `rect` is given in the same pixel space.
        let params = GlassParams::new(
            material,
            [0.0, 0.0],
            rect,
            [self.width as f32, self.height as f32],
        );
        unsafe { context.OMSetBlendState(Some(&self.blend), None, 0xffff_ffff) };
        self.renderer
            .draw_glass(context, target_rtv, target_size.0, target_size.1, &params);
        unsafe { context.OMSetBlendState(None::<&ID3D11BlendState>, None, 0xffff_ffff) };
    }
}

/// Merge ROIs that overlap or touch (inclusive edges) until no pair does.
fn merge_rois(mut rects: Vec<[i32; 4]>) -> Vec<[i32; 4]> {
    let touches =
        |a: &[i32; 4], b: &[i32; 4]| a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3];
    'restart: loop {
        for i in 0..rects.len() {
            for j in (i + 1)..rects.len() {
                if touches(&rects[i], &rects[j]) {
                    let b = rects.swap_remove(j);
                    let a = &mut rects[i];
                    *a = [
                        a[0].min(b[0]),
                        a[1].min(b[1]),
                        a[2].max(b[2]),
                        a[3].max(b[3]),
                    ];
                    continue 'restart;
                }
            }
        }
        return rects;
    }
}

#[cfg(test)]
mod tests {
    use super::merge_rois;

    #[test]
    fn disjoint_rois_stay_separate() {
        let out = merge_rois(vec![[0, 0, 10, 10], [100, 100, 110, 110]]);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn overlapping_and_touching_rois_merge() {
        let out = merge_rois(vec![[0, 0, 10, 10], [10, 0, 20, 10], [50, 50, 60, 60]]);
        assert_eq!(out.len(), 2);
        assert!(out.contains(&[0, 0, 20, 10]));
        assert!(out.contains(&[50, 50, 60, 60]));
    }

    #[test]
    fn merging_is_transitive() {
        // A overlaps B, B overlaps C, A and C do not overlap directly.
        let out = merge_rois(vec![[0, 0, 10, 10], [8, 0, 18, 10], [16, 0, 26, 10]]);
        assert_eq!(out, vec![[0, 0, 26, 10]]);
    }
}
