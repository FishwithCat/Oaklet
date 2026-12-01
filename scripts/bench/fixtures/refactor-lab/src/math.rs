fn clamp01(value: f64) -> f64 {
    value.max(0.0).min(1.0)
}

pub fn opacity(raw: f64) -> f64 {
    clamp01(raw)
}

pub fn progress(done: u32, total: u32) -> f64 {
    clamp01(done as f64 / total as f64)
}

pub fn blend(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * clamp01(t)
}
