//! A made-up picture with one clear object, to find out whether Vision works on this Mac.

/// A shaded ball standing on a table in front of a wall: width, height and RGBA.
pub fn picture() -> (usize, usize, Vec<u8>) {
    let (w, h) = (256usize, 256usize);
    let mut px = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let (fx, fy) = (x as f32, y as f32);
            let mut c = if y < 170 { [188.0 + fy * 0.12, 196.0, 204.0] } else { [150.0, 116.0 + (fx * 0.3).sin() * 5.0, 84.0] };
            let shadow = 1.0 - ((fx - 138.0) / 62.0).hypot((fy - 194.0) / 12.0);
            if shadow > 0.0 {
                c = c.map(|v| v * (1.0 - 0.5 * shadow.min(1.0)));
            }
            let (nx, ny) = ((fx - 126.0) / 58.0, (fy - 138.0) / 58.0);
            let r2 = nx * nx + ny * ny;
            if r2 < 1.0 {
                let nz = (1.0 - r2).sqrt();
                let lit = (nz * 0.6 - nx * 0.4 - ny * 0.65).max(0.0);
                let shine = lit.powi(24) * 160.0;
                c = [40.0 + 190.0 * lit + shine, 18.0 + 60.0 * lit + shine, 20.0 + 48.0 * lit + shine];
            }
            px.extend(c.map(|v| v.clamp(0.0, 255.0) as u8));
            px.push(255);
        }
    }
    (w, h, px)
}
