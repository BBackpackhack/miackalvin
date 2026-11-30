//! Profile effect renderers for [`EffectRenderer`]:
//! * `Particles` — canvas overlay driven by [`particles::ParticleSystem`]
//! * `Gradient`  — animated CSS gradient sweep
//! * `Overlay`   — looping animated image
//!
//! All renderers are bundled; packs only supply parameters and images.

pub mod particles;

use crate::state::use_app;
use leptos::prelude::*;
use miackalvin_proto::models::{Color, EffectRenderer};
use particles::{Motion, ParticleSystem};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use wasm_bindgen::JsCast;

/// Overlay layer to place inside a positioned container (profile card).
#[component]
pub fn ProfileEffectLayer(renderer: EffectRenderer) -> impl IntoView {
    let ctx = use_app();
    match renderer {
        EffectRenderer::Gradient {
            colors,
            speed,
            angle,
        } => {
            let stops: Vec<String> = colors.iter().map(|c| c.to_css()).collect();
            let stops = if stops.len() < 2 {
                vec!["#7565ff".into(), "#3fc8c0".into()]
            } else {
                stops
            };
            let secs = (12.0 / speed.clamp(0.1, 10.0)).clamp(1.5, 60.0);
            let style = format!(
                "background-image:linear-gradient({angle}deg,{},{});--fx-speed:{secs:.1}s",
                stops.join(","),
                stops[0]
            );
            view! { <div class="profile-effect-layer gradient" style=style aria-hidden="true"></div> }.into_any()
        }
        EffectRenderer::Overlay { image } => {
            let src = ctx.client().map(|c| c.http().media_url(&image.key));
            view! {
                <div class="profile-effect-layer" aria-hidden="true">
                    {src.map(|s| view! { <img src=s alt=""/> })}
                </div>
            }
            .into_any()
        }
        EffectRenderer::Particles {
            colors,
            rate,
            motion,
            size,
            ..
        } => view! { <ParticleCanvas colors=colors rate=rate motion=motion size=size/> }.into_any(),
    }
}

#[component]
fn ParticleCanvas(colors: Vec<Color>, rate: f32, motion: String, size: f32) -> impl IntoView {
    let ctx = use_app();
    let canvas = NodeRef::<leptos::html::Canvas>::new();
    let alive = Arc::new(AtomicBool::new(true));
    let palette: Vec<String> = if colors.is_empty() {
        vec!["#ffffff".into()]
    } else {
        colors.iter().map(|c| c.to_css()).collect()
    };
    let reduced =
        ctx.appearance.get_untracked().reduced_motion || crate::platform::prefers_reduced_motion();
    let motion = Motion::parse(&motion);
    {
        let alive = alive.clone();
        Effect::new(move |_| {
            if let Some(el) = canvas.get() {
                start(
                    el,
                    palette.clone(),
                    rate,
                    motion,
                    size,
                    reduced,
                    alive.clone(),
                );
            }
        });
    }
    on_cleanup(move || alive.store(false, Ordering::Relaxed));
    view! {
        <div class="profile-effect-layer" aria-hidden="true">
            <canvas node_ref=canvas></canvas>
        </div>
    }
}

struct Loop {
    sys: ParticleSystem,
    ctx2d: web_sys::CanvasRenderingContext2d,
    colors: Vec<String>,
    last: f64,
    dpr: f64,
}

fn draw(l: &Loop) {
    let (w, h) = (l.sys.width as f64, l.sys.height as f64);
    l.ctx2d.clear_rect(0.0, 0.0, w * l.dpr, h * l.dpr);
    for p in &l.sys.particles {
        l.ctx2d.set_global_alpha(p.alpha() as f64);
        l.ctx2d
            .set_fill_style_str(&l.colors[p.color % l.colors.len()]);
        l.ctx2d.begin_path();
        let _ = l.ctx2d.arc(
            p.x as f64 * l.dpr,
            p.y as f64 * l.dpr,
            p.size as f64 * l.dpr,
            0.0,
            std::f64::consts::TAU,
        );
        l.ctx2d.fill();
    }
}

fn start(
    el: web_sys::HtmlCanvasElement,
    colors: Vec<String>,
    rate: f32,
    motion: Motion,
    size: f32,
    reduced: bool,
    alive: Arc<AtomicBool>,
) {
    let dpr = web_sys::window()
        .map(|w| w.device_pixel_ratio())
        .unwrap_or(1.0);
    let (w, h) = (
        el.client_width().max(1) as f64,
        el.client_height().max(1) as f64,
    );
    el.set_width((w * dpr) as u32);
    el.set_height((h * dpr) as u32);
    let Some(ctx2d) = el
        .get_context("2d")
        .ok()
        .flatten()
        .and_then(|c| c.dyn_into::<web_sys::CanvasRenderingContext2d>().ok())
    else {
        return;
    };
    let seed = (js_sys::Math::random() * 1e9) as u64 + 1;
    let mut sys = ParticleSystem::new(w as f32, h as f32, motion, rate, size, colors.len(), seed);
    if reduced {
        // A single, still frame.
        for _ in 0..40 {
            sys.step(0.05);
        }
        draw(&Loop {
            sys,
            ctx2d,
            colors,
            last: 0.0,
            dpr,
        });
        return;
    }
    let state = Rc::new(RefCell::new(Loop {
        sys,
        ctx2d,
        colors,
        last: js_sys::Date::now(),
        dpr,
    }));
    tick(state, alive);
}

fn tick(state: Rc<RefCell<Loop>>, alive: Arc<AtomicBool>) {
    if !alive.load(Ordering::Relaxed) {
        return;
    }
    {
        let mut l = state.borrow_mut();
        let now = js_sys::Date::now();
        let dt = ((now - l.last) / 1000.0) as f32;
        l.last = now;
        l.sys.step(dt);
        draw(&l);
    }
    request_animation_frame(move || tick(state, alive));
}
