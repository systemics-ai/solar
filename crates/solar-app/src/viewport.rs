use std::sync::{Arc, Mutex};

use gpui::{
    App, Bounds, Element, ElementId, GlobalElementId, LayoutId, Pixels, RenderImage, Style, Window,
    relative,
};
use image::{Frame, RgbaImage};
use smallvec::smallvec;
use solar_engine::ViewportFrame;

/// Convert a BGRA `ViewportFrame` from `solar-engine` into a GPUI `RenderImage`
/// for GPU-accelerated Metal texture upload.
pub fn viewport_frame_to_render_image(frame: &ViewportFrame) -> Option<Arc<RenderImage>> {
    let buffer = RgbaImage::from_raw(frame.width, frame.height, frame.bgra.clone())?;
    let img_frame = Frame::new(buffer);
    Some(Arc::new(RenderImage::new(smallvec![img_frame])))
}

/// Invisible zero-overhead overlay element that records the exact laid-out viewport bounds
/// and window display scale factor so GPUI pointer coordinates map 1:1 to Chromium CSS coordinates.
pub struct ViewportBoundsObserver {
    pub shared_bounds: Arc<Mutex<Option<Bounds<Pixels>>>>,
    pub shared_scale: Arc<Mutex<f32>>,
}

impl Element for ViewportBoundsObserver {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = relative(1.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        if let Ok(mut guard) = self.shared_bounds.lock() {
            *guard = Some(bounds);
        }
        if let Ok(mut scale) = self.shared_scale.lock() {
            *scale = window.scale_factor();
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        _window: &mut Window,
        _cx: &mut App,
    ) {
    }
}
