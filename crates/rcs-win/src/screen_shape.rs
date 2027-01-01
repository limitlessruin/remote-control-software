//! Chooses a desktop size for the shape of the client's screen.

pub type Size = (u32, u32);

fn ratio(s: Size) -> f64 {
    f64::from(s.0.max(1)) / f64::from(s.1.max(1))
}

/// How much one shape has to be stretched to become the other; 0 if they are the same.
fn stretch(a: Size, b: Size) -> f64 {
    (ratio(a) / ratio(b)).ln().abs()
}

/// The largest size inside `native` with the client's shape. The width divides
/// by 16, as the encoder needs it. None if the client's shape is too far from any usual screen.
pub fn fitted(native: Size, client: Size) -> Option<Size> {
    if client.0 == 0 || client.1 == 0 || !(1.0..=3.0).contains(&ratio(client)) {
        return None;
    }
    let (w, h) = if ratio(client) > ratio(native) {
        (f64::from(native.0), f64::from(native.0) / ratio(client))
    } else {
        (f64::from(native.1) * ratio(client), f64::from(native.1))
    };
    let size = (((w / 16.0).round() as u32) * 16, ((h / 2.0).round() as u32) * 2);
    (size.0 >= 800 && size.1 >= 600 && size.0 <= native.0 && size.1 <= native.1).then_some(size)
}

/// The listed size that comes closest to the client's shape, and the largest of those.
pub fn nearest(modes: &[Size], client: Size) -> Option<Size> {
    let best = modes.iter().map(|&m| stretch(m, client)).min_by(f64::total_cmp)?;
    modes.iter().copied().filter(|&m| stretch(m, client) <= best + 0.02)
        .max_by_key(|&(w, h)| u64::from(w) * u64::from(h))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODES: [Size; 9] = [
        (2560, 1440), (1920, 1440), (1920, 1200), (1920, 1080), (1680, 1050), (1600, 1024), (1366, 768), (1280, 1024),
        (1280, 720),
    ];

    #[test]
    fn keeps_the_clients_shape_inside_the_screen() {
        assert_eq!(fitted((2560, 1440), (2360, 1640)), Some((2080, 1440)));
        assert_eq!(fitted((2560, 1440), (2622, 1206)), Some((2560, 1178)));
        assert_eq!(fitted((2560, 1440), (2560, 1440)), Some((2560, 1440)));
        assert_eq!(fitted((2560, 1440), (0, 5)), None);
        assert_eq!(fitted((2560, 1440), (5000, 1000)), None);
        assert_eq!(fitted((1024, 600), (1000, 1000)), None);
    }

    #[test]
    fn falls_back_to_the_closest_listed_size() {
        assert_eq!(nearest(&MODES, (2360, 1640)), Some((1920, 1440)));
        // 1366x768 is closer by a hair, but not worth the lost space.
        assert_eq!(nearest(&MODES, (2622, 1206)), Some((2560, 1440)));
        assert_eq!(nearest(&[], (2360, 1640)), None);
    }
}
