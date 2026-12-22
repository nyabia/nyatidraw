use super::*;
use gpui_kit::base::{Root, RootPlugin, TooltipOverlay};
use std::cell::RefCell;

#[derive(Default)]
struct OverlaySurfaces(Rc<RefCell<Vec<Bounds<Pixels>>>>);

impl Render for OverlaySurfaces {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl RootPlugin for OverlaySurfaces {
    fn decorate(
        &self,
        surface: AnyElement,
        root: &Root,
        _: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        let Ok(editor) = root.view().clone().downcast::<EditorView>() else {
            return surface;
        };
        let host = editor.read(cx).host.clone();
        let begin = self.0.clone();
        let finish = self.0.clone();
        div()
            .size_full()
            .child(
                canvas(move |_, _, _| begin.borrow_mut().clear(), |_, (), _, _| {})
                    .absolute()
                    .size_0(),
            )
            .child(surface)
            .child(
                deferred(
                    canvas(
                        |_, _, _| {},
                        move |_, (), window, _| {
                            let bounds = std::mem::take(&mut *finish.borrow_mut());
                            host.overlay_surface_bounds(window, &bounds);
                            *finish.borrow_mut() = bounds;
                        },
                    )
                    .absolute()
                    .size_0(),
                )
                .with_priority(usize::MAX),
            )
            .into_any_element()
    }
}

pub fn install_overlay_surfaces(cx: &mut App) {
    Root::register_plugin(cx, |_, _| OverlaySurfaces::default());
    // The default component renderer animates the tooltip, while the Base overlay
    // owns its hover, delay, placement and dismissal. Measure the same content
    // without animating its geometry so the separate drawing surface can clip it.
    cx.observe_new::<TooltipOverlay>(|overlay, _, _| {
        *overlay = std::mem::take(overlay)
            .render_with(|view, _, _, _| touch_regions::tooltip_surface(div().child(view)));
    })
    .detach();
}

pub(super) fn record(bounds: Bounds<Pixels>, window: &Window, cx: &App) {
    let bounds = bounds.intersect(&window.content_mask().bounds);
    if bounds.is_empty() {
        return;
    }
    let Some(root) = window.root::<Root>().flatten() else {
        return;
    };
    if let Some(surfaces) = root.read(cx).plugin::<OverlaySurfaces>() {
        surfaces.read(cx).0.borrow_mut().push(bounds);
    }
}
