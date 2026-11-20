//! Independent CPU consumer of the production HUD mesh, for font engineering QA.
//! This preview is not an OS-window capture or official-client comparison.
use mc_client::renderer::hud::{build_hud_ex, HudState};

fn main() {
    let args: Vec<_> = std::env::args().collect();
    let path = args.get(1).expect("font_preview <output.png> [width height literal-chat-line]");
    let width = args.get(2).map_or(1280, |s| s.parse::<u32>().unwrap());
    let height = args.get(3).map_or(720, |s| s.parse::<u32>().unwrap());
    let mut state = HudState::default();
    state.show_f3 = true;
    state.f3_lines = vec!["abc ABC 你好 § ♥ 123".into(), "I i W w 0123456789".into(),
                          "中文聊天与菜单字形".into()];
    state.chat_lines = vec!["<Player> Hello, 你好世界 ♥".into()];
    state.chat_open = true;
    state.chat_input = "abc ABC 你好".into();
    if let Some(line) = args.get(4) {
        state.show_f3 = false;
        state.chat_open = false;
        state.chat_lines = vec![line.clone()];
    }
    let (vertices, indices) = build_hud_ex(width, height, &state);
    let atlas = mc_client::renderer::font_atlas::global();
    let mut image = image::RgbaImage::from_pixel(width, height, image::Rgba([24, 28, 36, 255]));
    for quad in vertices.chunks_exact(4) {
        // Restore the fixed subpixel grid before testing coverage. Inverting
        // f32 NDC otherwise turns an intended left edge24.5 into24.500019,
        // incorrectly dropping the fragment centered exactly on that edge.
        let snap = |value: f32| (value * 256.0).round() / 256.0;
        let xs: Vec<f32> = quad.iter().map(|v| snap((v.pos[0] + 1.0) * width as f32 * 0.5)).collect();
        let ys: Vec<f32> = quad.iter().map(|v| snap((1.0 - v.pos[1]) * height as f32 * 0.5)).collect();
        let (left, right) = (xs.iter().copied().fold(f32::INFINITY, f32::min), xs.iter().copied().fold(f32::NEG_INFINITY, f32::max));
        let (top, bottom) = (ys.iter().copied().fold(f32::INFINITY, f32::min), ys.iter().copied().fold(f32::NEG_INFINITY, f32::max));
        let color = quad[0].color;
        for y in top.floor().max(0.0) as u32..bottom.ceil().min(height as f32).max(0.0) as u32 {
            for x in left.floor().max(0.0) as u32..right.ceil().min(width as f32).max(0.0) as u32 {
                if (x as f32 + 0.5) < left || (x as f32 + 0.5) >= right
                    || (y as f32 + 0.5) < top || (y as f32 + 0.5) >= bottom { continue; }
                let dst = image.get_pixel_mut(x, y);
                let tx = (x as f32 + 0.5-left)/(right-left);
                let ty = (y as f32 + 0.5-top)/(bottom-top);
                let uv = [quad[0].tex[0]+tx*(quad[2].tex[0]-quad[0].tex[0]),
                          quad[0].tex[1]+ty*(quad[2].tex[1]-quad[0].tex[1]),quad[0].tex[2]];
                let alpha = color[3] * atlas.map_or(1.0,|atlas| atlas.sample(uv) as f32/255.0);
                for channel in 0..3 {
                    dst[channel] = (color[channel] * alpha * 255.0
                                   + dst[channel] as f32 * (1.0 - alpha)).round() as u8;
                }
            }
        }
    }
    image.save(&path).expect("save preview");
    println!("HUD mesh: {} vertices, {} indices; {}", vertices.len(), indices.len(), path);
}
