//! CPU equivalent of the native PREVIEW fragment shader, sampled at inspector resolution.
use super::Material;
use fret_cpu::{CpuRenderError, CpuSampler, CpuTexture, CpuTextureFilter};
use std::f32::consts::PI;

pub const WIDTH: u32 = 264;
pub const HEIGHT: u32 = 172;
type Vec3 = [f32; 3];

fn dot(a: Vec3, b: Vec3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn normalize(v: Vec3) -> Vec3 {
    let len = dot(v, v).sqrt();
    v.map(|x| x / len)
}
fn smoothstep(lo: f32, hi: f32, x: f32) -> f32 {
    let t = ((x - lo) / (hi - lo)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

struct Light {
    nl: f32,
    nh2: f32,
    fresnel: f32,
}
impl Light {
    fn new(n: Vec3, direction: Vec3) -> Self {
        let l = normalize(direction);
        let h = normalize([l[0], l[1], l[2] + 1.]);
        Self {
            nl: dot(n, l).max(0.),
            nh2: dot(n, h).max(0.).powi(2),
            fresnel: (1. - h[2]).powi(5),
        }
    }
    fn ggx(&self, nv: f32, roughness: f32, metallic: f32, base: Vec3) -> Vec3 {
        let a2 = roughness.powi(4);
        let d = a2 / (PI * (self.nh2 * (a2 - 1.) + 1.).powi(2));
        let k = (roughness + 1.).powi(2) / 8.;
        let visibility = 0.25 / ((self.nl * (1. - k) + k) * (nv * (1. - k) + k));
        base.map(|b| {
            let f0 = 0.04 + (b - 0.04) * metallic;
            let f = f0 + (1. - f0) * self.fresnel;
            self.nl * ((1. - f) * (1. - metallic) * b / PI + f * d * visibility)
        })
    }
}

// Only the sphere and its antialiased rim depend on the material. Cache the
// normal-dependent terms once and leave the background pixels untouched.
struct Sample {
    index: usize,
    nv: f32,
    key: Light,
    rim: Light,
    base: Vec3,
    environment: Vec3,
    glow: f32,
    background: Vec3,
    blend: f32,
}

pub struct Sphere {
    pub rgba: Vec<u8>,
    pub material_rev: u32,
    last_material: Option<Material>,
    samples: Vec<Sample>,
    srgb: Vec<u8>,
}
impl Sphere {
    pub fn new() -> Self {
        let srgb: Vec<_> = (0..=16384)
            .map(|i| {
                let v = i as f32 / 16384.;
                let v = if v <= 0.0031308 {
                    12.92 * v
                } else {
                    1.055 * v.powf(1. / 2.4) - 0.055
                };
                (v * 255.).round() as u8
            })
            .collect();
        let mut rgba = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);
        let mut samples = Vec::with_capacity(15000);
        for row in 0..HEIGHT {
            for col in 0..WIDTH {
                let x = (col as f32 + 0.5 - 132.) / 68.;
                let y = (row as f32 + 0.5 - 80.) / 68.;
                let r = (x * x + y * y).sqrt();
                let shadow = (-2. * x * x - 64. * (y - 1.04).powi(2)).exp();
                let background = [0.018, 0.019, 0.025]
                    .map(|c| c * (1.85 + 0.55 * y - 0.61 * r) * (1. - 0.91 * shadow));
                let index = rgba.len();
                rgba.extend(background.map(|c| srgb[(c * 16384. + 0.5) as usize]));
                rgba.push(255);
                if r >= 1.004 {
                    continue;
                }
                let n = normalize([x, -y, (1. - r * r).max(0.).sqrt()]);
                let t = smoothstep(
                    -0.8,
                    0.9,
                    n[1] - 0.42 * n[0] + 0.12 * (5. * n[0] + 3. * n[2]).sin(),
                );
                let base: Vec3 = std::array::from_fn(|i| {
                    [0.055, 0.09, 0.56][i] * (1. - t) + [0.74, 0.13, 0.95][i] * t
                });
                let environment = std::array::from_fn(|i| {
                    base[i] * (0.1 + 0.55 * t) + (1. - n[2]).max(0.).powi(3) * [0.9, 0.63, 1.][i]
                });
                let center = normalize([-0.4, 0.5, 1.]);
                let offset = std::array::from_fn(|i| n[i] - center[i]);
                samples.push(Sample {
                    index,
                    nv: n[2].max(0.001),
                    key: Light::new(n, [-0.74, 0.91, 0.45]),
                    rim: Light::new(n, [0.9, 0.35, -0.45]),
                    base,
                    environment,
                    glow: (-6. * dot(offset, offset).sqrt()).exp(),
                    background,
                    blend: smoothstep(0.992, 1.004, r),
                });
            }
        }
        Self {
            rgba,
            samples,
            srgb,
            last_material: None,
            material_rev: 0,
        }
    }

    pub fn update(&mut self, material: Material) -> bool {
        if self.last_material == Some(material) {
            return false;
        }
        let [roughness, metallic, bloom, ev] = material.0;
        let exposure = ev.exp2();
        for s in &self.samples {
            let key = s.key.ggx(s.nv, roughness, metallic, s.base);
            let rim = s.rim.ggx(s.nv, roughness, metallic, s.base);
            for i in 0..3 {
                let light =
                    (s.environment[i] + key[i] * [6., 5., 4.][i] + rim[i] * [2., 5., 9.][i])
                        * exposure;
                let mapped = light / (1. + light) + bloom * s.glow;
                let linear = mapped + (s.background[i] - mapped) * s.blend;
                self.rgba[s.index + i] = self.srgb[(linear.min(1.) * 16384. + 0.5) as usize];
            }
        }
        self.last_material = Some(material);
        self.material_rev += 1;
        true
    }

    pub fn texture(&self) -> Result<CpuTexture, CpuRenderError> {
        Ok(
            CpuTexture::from_rgba8(WIDTH, HEIGHT, &self.rgba)?.with_sampler(CpuSampler {
                filter: CpuTextureFilter::Linear,
                ..Default::default()
            }),
        )
    }
}
