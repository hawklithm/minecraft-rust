//! Independent CPU consumer of the production HUD mesh, for font engineering QA.
//! This preview is not an OS-window capture or official-client comparison.
use mc_client::renderer::hud::{build_hud_ex, HudState};

fn main() {
    let path = std::env::args().nth(1).expect("font_preview <output.png>");
    let (width, height) = (1280u32, 720u32);
    let mut state = HudState::default();
    state.show_f3 = true;
    state.f3_lines = vec!["abc ABC 你好 § ♥ 123".into(), "I i W w 0123456789".into(),
                          "中文聊天与菜单字形".into()];
    state.chat_lines = vec!["<Player> Hello, 你好世界 ♥".into()];
    state.chat_open = true;
    state.chat_input = "abc ABC 你好".into();
    let (vertices, indices) = build_hud_ex(width, height, &state);
    let mut image = image::RgbaImage::from_pixel(width, height, image::Rgba([24, 28, 36, 255]));
    for quad in vertices.chunks_exact(4) {
        let xs: Vec<f32> = quad.iter().map(|v| (v.pos[0] + 1.0) * width as f32 * 0.5).collect();
        let ys: Vec<f32> = quad.iter().map(|v| (1.0 - v.pos[1]) * height as f32 * 0.5).collect();
        let (left, right) = (xs.iter().copied().fold(f32::INFINITY, f32::min), xs.iter().copied().fold(f32::NEG_INFINITY, f32::max));
        let (top, bottom) = (ys.iter().copied().fold(f32::INFINITY, f32::min), ys.iter().copied().fold(f32::NEG_INFINITY, f32::max));
        let color = quad[0].color;
        for y in top.floor().max(0.0) as u32..bottom.ceil().min(height as f32).max(0.0) as u32 {
            for x in left.floor().max(0.0) as u32..right.ceil().min(width as f32).max(0.0) as u32 {
                if (x as f32 + 0.5) < left || (x as f32 + 0.5) >= right
                    || (y as f32 + 0.5) < top || (y as f32 + 0.5) >= bottom { continue; }
                let dst = image.get_pixel_mut(x, y);
                for channel in 0..3 {
                    dst[channel] = (color[channel] * color[3] * 255.0
                                   + dst[channel] as f32 * (1.0 - color[3])).round() as u8;
                }
            }
        }
    }
    image.save(&path).expect("save preview");
    println!("HUD mesh: {} vertices, {} indices; {}", vertices.len(), indices.len(), path);
}
