"""Pack the pinned 26.3 GUI assets used by the core interaction screens."""
import argparse
import hashlib
import io
import json
from pathlib import Path
import zipfile

from PIL import Image

PINNED_CLIENT = '4508d006323f24fa02876310c192d739af56516eb259000ac50f0909a68c9a2d'


def crc32c(data):
    value = 0xffffffff
    for byte in data:
        value ^= byte
        for _ in range(8):
            value = (value >> 1) ^ (0x82f63b78 if value & 1 else 0)
    return value ^ 0xffffffff


def main():
    parser = argparse.ArgumentParser(__doc__)
    parser.add_argument('--jar', type=Path, default=Path('work/client-26.3.jar'))
    parser.add_argument('--out', type=Path, default=Path('work/mc-assets'))
    args = parser.parse_args()
    jar_sha = hashlib.sha256(args.jar.read_bytes()).hexdigest()
    if jar_sha != PINNED_CLIENT:
        raise ValueError('Expected the frozen official 26.3 client jar')
    prefix = 'assets/minecraft/textures/gui/'
    fixed = {'container/crafting_table.png', 'container/furnace.png',
             'sprites/hud/experience_bar_background.png',
             'sprites/hud/experience_bar_progress.png',
             'sprites/container/furnace/lit_progress.png',
             'sprites/container/furnace/burn_progress.png'}
    atlas = Image.new('RGBA', (1024, 1024))
    sprites = {}
    sources = {}
    x = y = row_height = 0
    with zipfile.ZipFile(args.jar) as jar:
        selected = sorted(name for name in jar.namelist() if name.startswith(prefix)
                          and name.endswith('.png') and
                          (name[len(prefix):] in fixed or
                           name.startswith(prefix + 'container/creative_inventory/') or
                           name.startswith(prefix + 'sprites/container/creative_inventory/')))
        if not fixed.issubset({name[len(prefix):] for name in selected}):
            raise ValueError('Required native GUI assets missing')
        for name in selected:
            raw = jar.read(name)
            with Image.open(io.BytesIO(raw)) as image:
                image = image.convert('RGBA')
                width, height = image.size
                if width > 1024 or height > 1024:
                    raise ValueError('GUI asset exceeds atlas size')
                if x + width > 1024:
                    x = 0
                    y += row_height
                    row_height = 0
                if y + height > 1024:
                    raise ValueError('GUI atlas overflow')
                key = name[len(prefix):].removesuffix('.png').removeprefix('sprites/')
                if key in sprites:
                    raise ValueError('Duplicate GUI resource key')
                atlas.paste(image, (x, y))
                sprites[key] = dict(x=x, y=y, width=width, height=height, layer=0)
                sources[key] = dict(path=name, png_sha256=hashlib.sha256(raw).hexdigest())
                x += width
                row_height = max(row_height, height)
    pixels = atlas.tobytes()
    manifest = dict(schema=1, side=1024, pages=1, format='RGBA8',
                    source_client_sha256=jar_sha, pixel_bytes=len(pixels),
                    pixels_crc32c=crc32c(pixels), sprites=sprites, sources=sources)
    args.out.mkdir(parents=True, exist_ok=True)
    (args.out / 'gui_sprites.rgba').write_bytes(pixels)
    (args.out / 'gui_sprites.json').write_text(json.dumps(manifest, indent=2) + '\n', encoding='utf-8')
    print(json.dumps(dict(sprites=len(sprites), pixels_sha256=hashlib.sha256(pixels).hexdigest(),
                         pixels_crc32c=manifest['pixels_crc32c'], side=1024, pages=1)))


if __name__ == '__main__':
    main()
