//! Bounded digits and a range separator for native annotation billboards.
pub(super) fn strokes(text: &str) -> Vec<[[f32; 2]; 2]> {
    const MASKS: [u8; 10] = [63, 6, 91, 79, 102, 109, 125, 7, 127, 111];
    const SEGMENTS: [[[f32; 2]; 2]; 7] = [
        [[0., 0.], [0.5, 0.]],
        [[0.5, 0.], [0.5, 0.5]],
        [[0.5, 0.5], [0.5, 1.]],
        [[0., 1.], [0.5, 1.]],
        [[0., 0.5], [0., 1.]],
        [[0., 0.], [0., 0.5]],
        [[0., 0.5], [0.5, 0.5]],
    ];
    let mut strokes = Vec::new();
    for (i, digit) in text.bytes().enumerate() {
        let mask = match digit {
            b'-' => 64,
            b'0'..=b'9' => MASKS[usize::from(digit - b'0')],
            _ => continue,
        };
        for (bit, segment) in SEGMENTS.iter().enumerate() {
            if mask & (1 << bit) != 0 {
                strokes.push(segment.map(|p| [p[0] + i as f32 * 0.75, p[1]]));
            }
        }
        if digit == b'1' {
            // A stem alone is ambiguous inside an attachment-site box.
            for segment in [[[0.25, 0.2], [0.5, 0.]], [[0.1, 1.], [0.5, 1.]]] {
                strokes.push(segment.map(|p| [p[0] + i as f32 * 0.75, p[1]]));
            }
        }
    }
    strokes
}
