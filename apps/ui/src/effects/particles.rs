//! Deterministic particle simulation for `EffectRenderer::Particles`
//! (drawn on a canvas overlay by [`super::ProfileEffectCanvas`]).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Rise,
    Fall,
    Orbit,
    Burst,
    Drift,
    /// Falling while swaying side to side (leaves, petals, snow).
    Sway,
    /// Rising while swaying (bubbles, hearts).
    Float,
    /// Appearing in place, pulsing in and out (stars, fireflies).
    Twinkle,
    /// Spiralling slowly around the centre (galaxies).
    Swirl,
}

impl Motion {
    pub fn parse(s: &str) -> Self {
        match s {
            "fall" => Self::Fall,
            "orbit" => Self::Orbit,
            "burst" => Self::Burst,
            "drift" => Self::Drift,
            "sway" => Self::Sway,
            "float" => Self::Float,
            "twinkle" => Self::Twinkle,
            "swirl" => Self::Swirl,
            _ => Self::Rise,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Particle {
    pub x: f32,
    pub y: f32,
    pub vx: f32,
    pub vy: f32,
    pub age: f32,
    pub life: f32,
    pub size: f32,
    pub color: usize,
    /// For orbit motion: angle + radius.
    pub angle: f32,
    pub radius: f32,
    /// Rotation of the sprite (radians) and its rate.
    pub rot: f32,
    pub vrot: f32,
    /// Per-particle phase for sway / twinkle.
    pub phase: f32,
}

impl Particle {
    /// 0 → 1 → 0 fade over the lifetime.
    pub fn alpha(&self) -> f32 {
        let t = (self.age / self.life).clamp(0.0, 1.0);
        (1.0 - (2.0 * t - 1.0).powi(2)).max(0.0)
    }
}

/// Small xorshift PRNG so the simulation is reproducible in tests.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }
    pub fn next_f32(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        (x >> 40) as f32 / (1u64 << 24) as f32
    }
    fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.next_f32()
    }
}

pub struct ParticleSystem {
    pub width: f32,
    pub height: f32,
    pub motion: Motion,
    /// Particles per second.
    pub rate: f32,
    pub size: f32,
    /// Max rotation speed (radians/s) for spinning sprites.
    pub spin: f32,
    pub colors: usize,
    pub particles: Vec<Particle>,
    pub max: usize,
    spawn_acc: f32,
    rng: Rng,
}

impl ParticleSystem {
    pub fn new(
        width: f32,
        height: f32,
        motion: Motion,
        rate: f32,
        size: f32,
        colors: usize,
        seed: u64,
    ) -> Self {
        Self {
            width,
            height,
            motion,
            rate: rate.clamp(0.0, 200.0),
            size: size.clamp(0.2, 4.0),
            spin: 0.0,
            colors: colors.max(1),
            particles: Vec::new(),
            max: 240,
            spawn_acc: 0.0,
            rng: Rng::new(seed),
        }
    }

    fn spawn(&mut self) {
        let (w, h) = (self.width, self.height);
        let r = &mut self.rng;
        let size = self.size * r.range(1.5, 4.0);
        let color = (r.next_f32() * self.colors as f32) as usize % self.colors;
        let life = r.range(1.6, 3.4);
        let (x, y, vx, vy, angle, radius) = match self.motion {
            Motion::Rise | Motion::Float => (
                r.range(0.0, w),
                h + 4.0,
                r.range(-8.0, 8.0),
                -r.range(20.0, 55.0),
                0.0,
                0.0,
            ),
            Motion::Fall | Motion::Sway => (
                r.range(0.0, w),
                -4.0,
                r.range(-10.0, 10.0),
                r.range(20.0, 50.0),
                0.0,
                0.0,
            ),
            Motion::Drift => (
                -4.0,
                r.range(0.0, h),
                r.range(15.0, 40.0),
                r.range(-6.0, 6.0),
                0.0,
                0.0,
            ),
            Motion::Burst => {
                let a = r.range(0.0, std::f32::consts::TAU);
                let s = r.range(30.0, 90.0);
                (w / 2.0, h / 2.0, a.cos() * s, a.sin() * s, 0.0, 0.0)
            }
            Motion::Orbit => {
                let a = r.range(0.0, std::f32::consts::TAU);
                let rad = r.range(0.25, 0.48) * w.min(h);
                (0.0, 0.0, 0.0, 0.0, a, rad)
            }
            Motion::Twinkle => (r.range(0.0, w), r.range(0.0, h), 0.0, 0.0, 0.0, 0.0),
            Motion::Swirl => {
                let a = r.range(0.0, std::f32::consts::TAU);
                let rad = r.range(0.15, 0.75) * w.max(h) * 0.5;
                (0.0, 0.0, 0.0, 0.0, a, rad)
            }
        };
        let slow = matches!(self.motion, Motion::Sway | Motion::Float);
        let (vx, vy) = if slow { (vx * 0.5, vy * 0.6) } else { (vx, vy) };
        let life = match self.motion {
            Motion::Sway | Motion::Float | Motion::Swirl => life * 1.8,
            _ => life,
        };
        let rot = r.range(0.0, std::f32::consts::TAU);
        let vrot = r.range(-1.0, 1.0) * self.spin;
        let phase = r.range(0.0, std::f32::consts::TAU);
        self.particles.push(Particle {
            x,
            y,
            vx,
            vy,
            age: 0.0,
            life,
            size,
            color,
            angle,
            radius,
            rot,
            vrot,
            phase,
        });
    }

    /// Advance by `dt` seconds.
    pub fn step(&mut self, dt: f32) {
        let dt = dt.clamp(0.0, 0.1);
        self.spawn_acc += self.rate * dt;
        while self.spawn_acc >= 1.0 {
            self.spawn_acc -= 1.0;
            if self.particles.len() < self.max {
                self.spawn();
            }
        }
        let (cx, cy) = (self.width / 2.0, self.height / 2.0);
        for p in &mut self.particles {
            p.age += dt;
            p.rot += p.vrot * dt;
            match self.motion {
                Motion::Orbit => {
                    p.angle += dt * 0.9;
                    p.x = cx + p.angle.cos() * p.radius;
                    p.y = cy + p.angle.sin() * p.radius * 0.6;
                }
                Motion::Swirl => {
                    p.angle += dt * (18.0 / p.radius.max(6.0));
                    p.radius = (p.radius - dt * 4.0).max(2.0);
                    p.x = cx + p.angle.cos() * p.radius;
                    p.y = cy + p.angle.sin() * p.radius * 0.55;
                }
                Motion::Twinkle => {}
                Motion::Sway | Motion::Float => {
                    let w = (p.age * 1.7 + p.phase).sin();
                    p.x += (p.vx + w * 22.0) * dt;
                    p.y += p.vy * dt;
                }
                _ => {
                    p.x += p.vx * dt;
                    p.y += p.vy * dt;
                    if self.motion == Motion::Burst {
                        p.vx *= 0.98;
                        p.vy *= 0.98;
                    }
                }
            }
        }
        let (w, h) = (self.width, self.height);
        self.particles.retain(|p| {
            p.age < p.life && p.x > -20.0 && p.x < w + 20.0 && p.y > -20.0 && p.y < h + 20.0
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawns_at_rate_and_expires() {
        let mut s = ParticleSystem::new(300.0, 200.0, Motion::Rise, 20.0, 1.0, 3, 7);
        for _ in 0..30 {
            s.step(1.0 / 30.0);
        }
        // ~20 spawned in one second; some may have left already
        assert!(
            (15..=21).contains(&s.particles.len()),
            "{}",
            s.particles.len()
        );
        assert!(s.particles.iter().all(|p| p.color < 3));
        assert!(s.particles.iter().all(|p| (0.0..=1.0).contains(&p.alpha())));
        // rising particles move up
        assert!(s.particles.iter().all(|p| p.vy < 0.0));
        for _ in 0..300 {
            s.step(0.05);
        }
        assert!(s.particles.len() <= s.max);
        s.rate = 0.0;
        for _ in 0..200 {
            s.step(0.05);
        }
        assert!(s.particles.is_empty(), "all expire");
    }

    #[test]
    fn orbit_stays_on_ring() {
        let mut s = ParticleSystem::new(200.0, 200.0, Motion::parse("orbit"), 10.0, 1.0, 1, 3);
        for _ in 0..20 {
            s.step(0.05);
        }
        for p in &s.particles {
            let dx = p.x - 100.0;
            assert!(dx.abs() <= p.radius + 0.01);
        }
        assert_eq!(Motion::parse("weird"), Motion::Rise);
    }

    #[test]
    fn rng_is_deterministic() {
        let mut a = Rng::new(42);
        let mut b = Rng::new(42);
        for _ in 0..10 {
            let (x, y) = (a.next_f32(), b.next_f32());
            assert_eq!(x, y);
            assert!((0.0..1.0).contains(&x));
        }
    }
}
