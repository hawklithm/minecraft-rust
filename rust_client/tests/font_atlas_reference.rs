use mc_client::renderer::{font::Font, font_atlas::{FontAtlas,PAGE_SIDE,MAX_PAGES}};

#[test]
#[ignore = "requires the verified local same-version provider cache"]
fn atlas_provider_pixels_preserve_every_cached_glyph() {
    let path = std::path::PathBuf::from(std::env::var("MC_ASSETS").unwrap()).join("font_cache.bin");
    let font = Font::decode(&std::fs::read(path).unwrap()).unwrap();
    let atlas = FontAtlas::build(&font,PAGE_SIDE,MAX_PAGES).unwrap();
    let (mut glyphs,mut ink) = (0usize,0usize);
    for (ch,glyph) in font.iter() {
        glyphs += 1;
        if glyph.rows.iter().all(|row| *row == 0) {
            assert!(atlas.glyph(ch).is_none()); continue;
        }
        let rect = atlas.glyph(ch).unwrap();
        assert_eq!(rect.width,glyph.width as u32);
        assert_eq!(rect.height,glyph.rows.len() as u32);
        let at = |x,y| atlas.pixels[((rect.layer*atlas.side+rect.y+y)*atlas.side+rect.x+x) as usize];
        for (y,bits) in glyph.rows.iter().enumerate() {
            for x in 0..glyph.width {
                let expected = if bits & (1<<x) != 0 {255} else {0};
                assert_eq!(at(x as u32,y as u32),expected,"{ch:?} ({x},{y})");
                ink += (expected != 0) as usize;
            }
        }
        for x in 0..rect.width { assert_eq!(at(x,rect.height),0,"lower padding {ch:?}"); }
        for y in 0..rect.height { assert_eq!(at(rect.width,y),0,"right padding {ch:?}"); }
    }
    assert!(glyphs > 100_000);
    assert_eq!(atlas.pixels.iter().filter(|value| **value != 0).count(),ink+1);
    assert!(atlas.pixels.len() <= 64*1024*1024);
    println!("All provider glyphs={glyphs} ink={ink}; R8 {}x{}x{} = {} bytes",
        atlas.side,atlas.side,atlas.layers,atlas.pixels.len());
}
