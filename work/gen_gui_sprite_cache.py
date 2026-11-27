"""Pack the pinned 26.3 GUI assets used by the core interaction screens."""
import argparse
import shutil
import hashlib
import io
import json
from pathlib import Path
import zipfile

from PIL import Image

PINNED_CLIENT = '4508d006323f24fa02876310c192d739af56516eb259000ac50f0909a68c9a2d'
CONTAINER_GUI = {
    'container/generic_54': ('assets/minecraft/textures/gui/container/generic_54.png', (512, 512)),
    'container/slot_highlight_back': ('assets/minecraft/textures/gui/sprites/container/slot_highlight_back.png', (768, 512)),
    'container/slot_highlight_front': ('assets/minecraft/textures/gui/sprites/container/slot_highlight_front.png', (792, 512)),
}


def crc32c(data):
    value = 0xffffffff
    for byte in data:
        value ^= byte
        for _ in range(8):
            value = (value >> 1) ^ (0x82f63b78 if value & 1 else 0)
    return value ^ 0xffffffff


def file_sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def canonical_profile_sha256(rows):
    body = ''.join(f"{row['sha256']}  {row['path']}\n"
                   for row in sorted(rows, key=lambda row: row['path']))
    return hashlib.sha256(body.encode('utf-8')).hexdigest()


def append_container_sprites(args, jar_sha):
    base = args.base_profile.resolve()
    out = args.out.resolve()
    report = args.report.resolve()
    if not base.is_dir():
        raise FileNotFoundError(f'base profile missing: {base}')
    if out.exists():
        raise FileExistsError(f'refusing to overwrite output profile: {out}')
    if report.exists():
        raise FileExistsError(f'refusing to overwrite report: {report}')
    report.parent.mkdir(parents=True, exist_ok=True)

    base_manifest = json.loads(args.base_manifest.read_text(encoding='utf-8'))
    rows = base_manifest.get('candidate_files')
    if not isinstance(rows, list) or len(rows) != 13:
        raise ValueError('base manifest must contain thirteen candidate_files')
    names = [Path(row['path']).name for row in rows]
    if len(set(names)) != 13 or {path.name for path in base.iterdir() if path.is_file()} != set(names):
        raise ValueError('base profile does not match its thirteen-file manifest')
    actual_rows = []
    for row in rows:
        path = base / Path(row['path']).name
        digest = file_sha256(path)
        if path.stat().st_size != row['bytes'] or digest != row['sha256']:
            raise ValueError(f'frozen chest profile input drift: {row["path"]}')
        actual_rows.append({'path': row['path'], 'bytes': path.stat().st_size, 'sha256': digest})
    if canonical_profile_sha256(actual_rows) != base_manifest.get('candidate_profile_sha256'):
        raise ValueError('base profile canonical hash mismatch')

    meta_path = base / 'gui_sprites.json'
    pixels_path = base / 'gui_sprites.rgba'
    meta = json.loads(meta_path.read_text(encoding='utf-8'))
    side, pages = meta.get('side'), meta.get('pages')
    if (side, pages, meta.get('format')) != (1024, 1, 'RGBA8'):
        raise ValueError('frozen GUI profile must be a 1024x1024 single RGBA8 page')
    pixels = pixels_path.read_bytes()
    if len(pixels) != side * side * pages * 4 or len(meta['sprites']) != 39:
        raise ValueError('frozen GUI cache has unexpected byte length or sprite count')
    if crc32c(pixels) != meta.get('pixels_crc32c') or len(pixels) != meta.get('pixel_bytes'):
        raise ValueError('frozen GUI atlas CRC or pixel length is inconsistent')
    if set(meta['sprites']) != set(meta['sources']):
        raise ValueError('frozen sprite/source keys differ')

    def rect(key, sprite):
        x, y, width, height = (sprite[k] for k in ('x', 'y', 'width', 'height'))
        if sprite.get('layer') != 0 or min(x, y) < 0 or width <= 0 or height <= 0 or x + width > side or y + height > side:
            raise ValueError(f'invalid single-page sprite rectangle for {key}: {sprite}')
        return x, y, x + width, y + height

    def overlaps(left, right):
        return left[0] < right[2] and right[0] < left[2] and left[1] < right[3] and right[1] < left[3]

    occupied = {key: rect(key, sprite) for key, sprite in meta['sprites'].items()}
    for index, (left_key, left) in enumerate(occupied.items()):
        for right_key, right in list(occupied.items())[index + 1:]:
            if overlaps(left, right):
                raise ValueError(f'base sprite rectangles overlap: {left_key} and {right_key}')
    new_rects = {}
    assets = {}
    for key, (resource, (x, y)) in CONTAINER_GUI.items():
        if key in occupied:
            raise ValueError(f'base profile already contains target sprite {key}')
        with zipfile.ZipFile(args.jar) as archive:
            raw = archive.read(resource)
        with Image.open(io.BytesIO(raw)) as source:
            image = source.convert('RGBA')
        width, height = image.size
        bounds = (x, y, x + width, y + height)
        if bounds[2] > side or bounds[3] > side:
            raise ValueError(f'target sprite exceeds atlas bounds: {key} {bounds}')
        for old_key, old_bounds in occupied.items():
            if overlaps(bounds, old_bounds):
                raise ValueError(f'target {key} overlaps old sprite {old_key}')
        for other_key, other_bounds in new_rects.items():
            if overlaps(bounds, other_bounds):
                raise ValueError(f'target sprites overlap: {key} and {other_key}')
        new_rects[key] = bounds
        meta['sprites'][key] = {'x': x, 'y': y, 'width': width, 'height': height, 'layer': 0}
        meta['sources'][key] = {'path': resource, 'png_sha256': hashlib.sha256(raw).hexdigest()}
        assets[key] = (image, raw)

    atlas = Image.frombytes('RGBA', (side, side), pixels)
    old_sprite_hashes = {}
    for key, bounds in occupied.items():
        old_sprite_hashes[key] = hashlib.sha256(atlas.crop(bounds).tobytes()).hexdigest()
    new_sprite_pixels = {}
    for key, (image, _raw) in assets.items():
        x, y, x2, y2 = new_rects[key]
        atlas.paste(image, (x, y))
        new_sprite_pixels[key] = hashlib.sha256(image.tobytes()).hexdigest()
        if atlas.crop((x, y, x2, y2)).tobytes() != image.tobytes():
            raise AssertionError(f'new sprite paste did not preserve source RGBA pixels: {key}')
    output_pixels = atlas.tobytes()
    if crc32c(output_pixels) == meta['pixels_crc32c']:
        raise AssertionError('GUI atlas CRC unexpectedly unchanged after adding three sprites')
    meta['pixel_bytes'] = len(output_pixels)
    meta['pixels_crc32c'] = crc32c(output_pixels)

    out.mkdir(parents=True, exist_ok=False)
    for name in names:
        shutil.copyfile(base / name, out / name)
    (out / 'gui_sprites.rgba').write_bytes(output_pixels)
    (out / 'gui_sprites.json').write_text(json.dumps(meta, indent=2) + '\n', encoding='utf-8')
    if len([p for p in out.iterdir() if p.is_file()]) != 13:
        raise AssertionError('candidate profile must retain exactly thirteen runtime files')
    output_rows = []
    for row in actual_rows:
        path = out / Path(row['path']).name
        output_rows.append({'path': row['path'], 'bytes': path.stat().st_size, 'sha256': file_sha256(path)})
    changed_files = [row['path'] for row in output_rows
                     if row['sha256'] != next(old['sha256'] for old in actual_rows if old['path'] == row['path'])]
    if set(changed_files) != {'work/mc-assets/gui_sprites.json', 'work/mc-assets/gui_sprites.rgba'}:
        raise AssertionError(f'unexpected changed files in candidate profile: {changed_files}')
    result = {
        'schema': 1,
        'status': 'GUI_RESOURCE_PROFILE_READY',
        'scope': 'generic_54 panel and native slot highlight back/front sprites only',
        'jar_sha256': jar_sha,
        'base_path': str(base),
        'base_profile_sha256': base_manifest['candidate_profile_sha256'],
        'candidate_path': str(out),
        'candidate_profile_sha256': canonical_profile_sha256(output_rows),
        'file_count': len(output_rows),
        'base_files': actual_rows,
        'candidate_files': output_rows,
        'changed_files': changed_files,
        'preserved_old_sprite_count': len(old_sprite_hashes),
        'old_sprite_rgba_sha256': old_sprite_hashes,
        'new_sprites': {
            key: {'source': CONTAINER_GUI[key][0], 'source_png_sha256': hashlib.sha256(assets[key][1]).hexdigest(),
                  'rect': meta['sprites'][key], 'rgba_sha256': new_sprite_pixels[key]}
            for key in CONTAINER_GUI
        },
        'atlas': {'side': side, 'pages': pages, 'pixel_bytes': len(output_pixels),
                  'rgba_sha256': hashlib.sha256(output_pixels).hexdigest(),
                  'crc32c': meta['pixels_crc32c']},
    }
    report.parent.mkdir(parents=True, exist_ok=True)
    report.write_text(json.dumps(result, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')
    print(json.dumps({'status': result['status'], 'sprite_count': len(meta['sprites']),
                      'profile_sha256': result['candidate_profile_sha256'],
                      'changed_files': changed_files, 'report': str(report)}, ensure_ascii=False))
def main():
    parser = argparse.ArgumentParser(__doc__)
    parser.add_argument('--jar', type=Path, default=Path('work/client-26.3.jar'))
    parser.add_argument('--out', type=Path, default=Path('work/mc-assets'))
    parser.add_argument('--base-profile', type=Path)
    parser.add_argument('--base-manifest', type=Path)
    parser.add_argument('--report', type=Path)
    args = parser.parse_args()
    jar_sha = hashlib.sha256(args.jar.read_bytes()).hexdigest()
    if jar_sha != PINNED_CLIENT:
        raise ValueError('Expected the frozen official 26.3 client jar')
    if args.base_profile is not None:
        if args.base_manifest is None or args.report is None:
            parser.error('--base-profile requires --base-manifest and --report')
        append_container_sprites(args, jar_sha)
        return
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
