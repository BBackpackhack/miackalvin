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
            shape,
            glow,
            spin,
            ..
        } => view! {
            <ParticleCanvas colors=colors rate=rate motion=motion size=size
                shape=Shape::parse(&shape) glow=glow spin=spin/>
        }
        .into_any(),
    }
}

#[component]
fn ParticleCanvas(
    colors: Vec<Color>,
    rate: f32,
    motion: String,
    size: f32,
    shape: Shape,
    glow: bool,
    spin: f32,
) -> impl IntoView {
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
                    Style {
                        colors: palette.clone(),
                        shape,
                        glow,
                    },
                    Params {
                        rate,
                        motion,
                        size,
                        spin,
                    },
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

/// Sprite drawn for each particle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Circle,
    Star,
    Sparkle,
    Petal,
    Heart,
    Snowflake,
    Spark,
    Confetti,
    Bubble,
    Orb,
    Leaf,
}

impl Shape {
    pub fn parse(s: &str) -> Self {
        match s {
            "star" => Self::Star,
            "sparkle" => Self::Sparkle,
            "petal" => Self::Petal,
            "heart" => Self::Heart,
            "snowflake" => Self::Snowflake,
            "spark" => Self::Spark,
            "confetti" => Self::Confetti,
            "bubble" => Self::Bubble,
            "orb" => Self::Orb,
            "leaf" => Self::Leaf,
            _ => Self::Circle,
        }
    }
}

struct Style {
    colors: Vec<String>,
    shape: Shape,
    glow: bool,
}

struct Params {
    rate: f32,
    motion: Motion,
    size: f32,
    spin: f32,
}

struct Loop {
    sys: ParticleSystem,
    ctx2d: web_sys::CanvasRenderingContext2d,
    style: Style,
    last: f64,
    dpr: f64,
}

type Ctx = web_sys::CanvasRenderingContext2d;

fn star_path(c: &Ctx, points: u32, outer: f64, inner: f64) {
    c.begin_path();
    let n = points * 2;
    for i in 0..n {
        let r = if i % 2 == 0 { outer } else { inner };
        let a = std::f64::consts::PI * i as f64 / points as f64 - std::f64::consts::FRAC_PI_2;
        let (x, y) = (a.cos() * r, a.sin() * r);
        if i == 0 {
            c.move_to(x, y);
        } else {
            c.line_to(x, y);
        }
    }
    c.close_path();
}

fn heart_path(c: &Ctx, s: f64) {
    c.begin_path();
    c.move_to(0.0, s * 0.9);
    c.bezier_curve_to(-s * 1.4, -s * 0.1, -s * 0.7, -s * 1.15, 0.0, -s * 0.4);
    c.bezier_curve_to(s * 0.7, -s * 1.15, s * 1.4, -s * 0.1, 0.0, s * 0.9);
    c.close_path();
}

/// Draws one sprite of radius `s`, centred on the origin (already rotated).
fn sprite(c: &Ctx, shape: Shape, s: f64, color: &str, p: &particles::Particle) {
    use std::f64::consts::{PI, TAU};
    c.set_fill_style_str(color);
    c.set_stroke_style_str(color);
    match shape {
        Shape::Circle => {
            c.begin_path();
            let _ = c.arc(0.0, 0.0, s, 0.0, TAU);
            c.fill();
        }
        Shape::Orb => {
            if let Ok(g) = c.create_radial_gradient(0.0, 0.0, 0.0, 0.0, 0.0, s * 2.2) {
                let _ = g.add_color_stop(0.0, "rgba(255,255,255,0.95)");
                let _ = g.add_color_stop(0.25, color);
                let _ = g.add_color_stop(1.0, "rgba(0,0,0,0)");
                c.set_fill_style_canvas_gradient(&g);
            }
            c.begin_path();
            let _ = c.arc(0.0, 0.0, s * 2.2, 0.0, TAU);
            c.fill();
        }
        Shape::Star => {
            star_path(c, 5, s * 1.3, s * 0.55);
            c.fill();
        }
        Shape::Sparkle => {
            // Four-pointed twinkle with a bright core.
            star_path(c, 4, s * 1.8, s * 0.32);
            c.fill();
            c.set_fill_style_str("rgba(255,255,255,0.9)");
            c.begin_path();
            let _ = c.arc(0.0, 0.0, s * 0.35, 0.0, TAU);
            c.fill();
        }
        Shape::Petal => {
            c.begin_path();
            let _ = c.ellipse(0.0, 0.0, s * 1.3, s * 0.75, 0.0, 0.0, TAU);
            c.fill();
            // notch at the tip
            c.set_global_composite_operation("destination-out").ok();
            c.begin_path();
            let _ = c.arc(s * 1.35, 0.0, s * 0.35, 0.0, TAU);
            c.fill();
            c.set_global_composite_operation("source-over").ok();
            c.set_fill_style_str("rgba(255,255,255,0.35)");
            c.begin_path();
            let _ = c.ellipse(-s * 0.2, -s * 0.15, s * 0.6, s * 0.25, 0.0, 0.0, TAU);
            c.fill();
        }
        Shape::Leaf => {
            c.begin_path();
            c.move_to(-s * 1.4, 0.0);
            c.quadratic_curve_to(0.0, -s * 1.1, s * 1.4, 0.0);
            c.quadratic_curve_to(0.0, s * 1.1, -s * 1.4, 0.0);
            c.fill();
            c.set_stroke_style_str("rgba(0,0,0,0.25)");
            c.set_line_width(s * 0.12);
            c.begin_path();
            c.move_to(-s * 1.3, 0.0);
            c.line_to(s * 1.2, 0.0);
            c.stroke();
        }
        Shape::Heart => {
            heart_path(c, s * 1.2);
            c.fill();
            c.set_fill_style_str("rgba(255,255,255,0.45)");
            c.begin_path();
            let _ = c.ellipse(-s * 0.5, -s * 0.45, s * 0.28, s * 0.18, -0.6, 0.0, TAU);
            c.fill();
        }
        Shape::Snowflake => {
            c.set_line_width((s * 0.22).max(0.8));
            c.set_line_cap("round");
            c.begin_path();
            for k in 0..6 {
                let a = PI / 3.0 * k as f64;
                let (dx, dy) = (a.cos(), a.sin());
                c.move_to(0.0, 0.0);
                c.line_to(dx * s * 1.5, dy * s * 1.5);
                let (mx, my) = (dx * s * 0.85, dy * s * 0.85);
                for side in [-0.7f64, 0.7] {
                    let b = a + side;
                    c.move_to(mx, my);
                    c.line_to(mx + b.cos() * s * 0.5, my + b.sin() * s * 0.5);
                }
            }
            c.stroke();
        }
        Shape::Spark => {
            // A streak along the direction of travel (rotation is ignored).
            let sp = (p.vx * p.vx + p.vy * p.vy).sqrt().max(1.0) as f64;
            let (ux, uy) = (p.vx as f64 / sp, p.vy as f64 / sp);
            let len = s * 3.5;
            c.set_line_width((s * 0.5).max(0.8));
            c.set_line_cap("round");
            c.begin_path();
            c.move_to(0.0, 0.0);
            c.line_to(-ux * len, -uy * len);
            c.stroke();
        }
        Shape::Confetti => {
            // Tumbling paper: squash one axis with the phase to fake 3-D flips.
            let flip = (p.age as f64 * 6.0 + p.phase as f64).cos();
            c.fill_rect(
                -s * 0.6,
                -s * 1.1 * flip.abs().max(0.12),
                s * 1.2,
                s * 2.2 * flip.abs().max(0.12),
            );
        }
        Shape::Bubble => {
            c.set_line_width((s * 0.18).max(0.8));
            c.begin_path();
            let _ = c.arc(0.0, 0.0, s * 1.4, 0.0, TAU);
            c.stroke();
            c.set_global_alpha(c.global_alpha() * 0.18);
            c.fill();
            c.set_global_alpha(c.global_alpha() / 0.18);
            c.set_fill_style_str("rgba(255,255,255,0.85)");
            c.begin_path();
            let _ = c.ellipse(-s * 0.5, -s * 0.55, s * 0.35, s * 0.2, -0.7, 0.0, TAU);
            c.fill();
        }
    }
}

fn draw(l: &Loop) {
    let c = &l.ctx2d;
    let (w, h) = (l.sys.width as f64, l.sys.height as f64);
    let _ = c.set_transform(1.0, 0.0, 0.0, 1.0, 0.0, 0.0);
    c.clear_rect(0.0, 0.0, w * l.dpr, h * l.dpr);
    let n = l.style.colors.len();
    for p in &l.sys.particles {
        let color = &l.style.colors[p.color % n];
        c.save();
        let _ = c.translate(p.x as f64 * l.dpr, p.y as f64 * l.dpr);
        if l.style.shape != Shape::Spark {
            let _ = c.rotate(p.rot as f64);
        }
        c.set_global_alpha(p.alpha() as f64);
        if l.style.glow {
            c.set_shadow_color(color);
            c.set_shadow_blur(p.size as f64 * 2.5 * l.dpr);
        }
        sprite(c, l.style.shape, p.size as f64 * l.dpr, color, p);
        c.restore();
    }
}

fn start(
    el: web_sys::HtmlCanvasElement,
    style: Style,
    params: Params,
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
    let mut sys = ParticleSystem::new(
        w as f32,
        h as f32,
        params.motion,
        params.rate,
        params.size,
        style.colors.len(),
        seed,
    );
    sys.spin = params.spin;
    // Start mid-flow instead of with an empty card.
    for _ in 0..60 {
        sys.step(0.05);
    }
    if reduced {
        draw(&Loop {
            sys,
            ctx2d,
            style,
            last: 0.0,
            dpr,
        });
        return;
    }
    let state = Rc::new(RefCell::new(Loop {
        sys,
        ctx2d,
        style,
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
