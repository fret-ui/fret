//! X11 desktop geometry, pointer queries and background connection setup.
#[cfg(target_os = "linux")]
mod native;
#[cfg(target_os = "linux")]
pub use native::X11;

fn crtc_reply_bounds(reply: &[u8]) -> Option<[f64; 4]> {
    let [1, 0, .., x0, x1, y0, y1, w0, w1, h0, h1] = *reply.get(..20)? else {
        return None;
    };
    let width = u16::from_ne_bytes([w0, w1]);
    let height = u16::from_ne_bytes([h0, h1]);
    if width == 0 || height == 0 {
        return None;
    }
    Some([
        i16::from_ne_bytes([x0, x1]).into(),
        i16::from_ne_bytes([y0, y1]).into(),
        width.into(),
        height.into(),
    ])
}

#[test]
fn crtc_reply_bounds_preserve_rotated_extents_and_reject_invalid_replies() {
    let mut reply = [0; 32];
    reply[0] = 1;
    reply[12..14].copy_from_slice(&(-1080_i16).to_ne_bytes());
    reply[16..18].copy_from_slice(&1080_u16.to_ne_bytes());
    assert_eq!(crtc_reply_bounds(&reply), None);
    reply[18..20].copy_from_slice(&1920_u16.to_ne_bytes());
    assert_eq!(crtc_reply_bounds(&reply), Some([-1080., 0., 1080., 1920.]));
    assert_eq!(crtc_reply_bounds(&reply[..19]), None);
    reply[1] = 1;
    assert_eq!(crtc_reply_bounds(&reply), None);
}
