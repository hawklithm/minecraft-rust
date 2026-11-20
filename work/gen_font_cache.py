"""Compile local 26.3 bitmap/space/unihex providers into a bounded glyph cache.

Original font files and the generated cache stay under ignored work/mc-assets.
--fetch obtains only font objects in the SHA-1 pinned official asset index.
"""
import argparse
import hashlib
import io
import json
from pathlib import Path
import struct
import urllib.request
import zipfile
from PIL import Image


def resolve(identifier, prefix):
    namespace, path = identifier.split(':', 1)
    if namespace != 'minecraft' or '..' in path.split('/'):
        raise ValueError('unsupported resource identifier: ' + identifier)
    return f'assets/{namespace}/{prefix}{path}'


def fetch_fonts(metadata, cache):
    spec = json.loads(metadata.read_text())['assetIndex']
    raw = urllib.request.urlopen(spec['url'], timeout=30).read()
    if hashlib.sha1(raw).hexdigest() != spec['sha1']:
        raise ValueError('asset-index hash mismatch')
    cache.mkdir(parents=True, exist_ok=True)
    (cache / 'asset_index.json').write_bytes(raw)
    for key, obj in json.loads(raw)['objects'].items():
        if not key.startswith('minecraft/font/'):
            continue
        target = cache / key
        if target.exists() and hashlib.sha1(target.read_bytes()).hexdigest() == obj['hash']:
            continue
        value = urllib.request.urlopen('https://resources.download.minecraft.net/' + obj['hash'][:2] + '/' + obj['hash'], timeout=30).read()
        if len(value) != obj['size'] or hashlib.sha1(value).hexdigest() != obj['hash']:
            raise ValueError('font object hash mismatch: ' + key)
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(value)


def compile_font(jar_path, cache):
    glyphs, sources, providers = {}, {}, []
    with zipfile.ZipFile(jar_path) as jar:
        def resource(name):
            external = cache / name.removeprefix('assets/')
            raw = external.read_bytes() if external.is_file() else jar.read(name)
            sources[name] = hashlib.sha256(raw).hexdigest()
            return raw

        def visit(identifier, chain=()):
            if identifier in chain:
                raise ValueError('cyclic font reference: ' + identifier)
            document = json.loads(resource(resolve(identifier, 'font/') + '.json'))
            for provider in document['providers']:
                if any(value != {'uniform': False, 'jp': False}.get(key, False)
                       for key, value in provider.get('filter', {}).items()):
                    continue
                kind = provider['type'].removeprefix('minecraft:')
                providers.append({'font': identifier, 'type': kind})
                if kind == 'reference':
                    visit(provider['id'], chain + (identifier,))
                elif kind == 'space':
                    for ch, advance in provider['advances'].items():
                        glyphs.setdefault(ord(ch), (float(advance), 1.0, 0.0, 0, []))
                elif kind == 'bitmap':
                    image = Image.open(io.BytesIO(resource(resolve(provider['file'], 'textures/')))).convert('RGBA')
                    if any(pixel[3] and pixel != (255, 255, 255, 255) for pixel in image.getdata()):
                        raise ValueError('colored/partial-alpha font glyphs require the RGBA atlas path')
                    chars = provider['chars']
                    cols = len(chars[0])
                    if not cols or any(len(row) != cols for row in chars):
                        raise ValueError('irregular bitmap provider grid')
                    width, height = image.width // cols, image.height // len(chars)
                    if image.width % cols or image.height % len(chars) or not (0 < width <= 32 and 0 < height <= 32):
                        raise ValueError('unsupported bitmap dimensions')
                    scale = provider.get('height', 8) / height
                    for row, text in enumerate(chars):
                        for col, ch in enumerate(text):
                            if ch == '\0' or ord(ch) in glyphs:
                                continue
                            bits = [sum(1 << x for x in range(width)
                                        if image.getpixel((col * width + x, row * height + y))[3])
                                    for y in range(height)]
                            actual = max((value.bit_length() for value in bits), default=0)
                            advance = int(actual * scale + .5) + 1
                            glyphs[ord(ch)] = (float(advance), scale, float(7 - provider['ascent']), actual, bits)
                elif kind == 'unihex':
                    raw = resource(resolve(provider['hex_file'], ''))
                    with zipfile.ZipFile(io.BytesIO(raw)) as hexzip:
                        for name in sorted(hexzip.namelist()):
                            if not name.endswith('.hex'):
                                continue
                            for line in hexzip.read(name).decode('ascii').splitlines():
                                code, pixels = line.split(':')
                                cp = int(code, 16)
                                if cp in glyphs or 0xd800 <= cp <= 0xdfff:
                                    continue
                                width = len(pixels) // 4
                                if width not in (8, 16, 24, 32) or len(pixels) != width * 4:
                                    raise ValueError('unsupported unihex width')
                                rows = [int(pixels[y * width // 4:(y + 1) * width // 4], 16) for y in range(16)]
                                occupied = [x for x in range(width) if any(value & (1 << (width - 1 - x)) for value in rows)]
                                left, right = (min(occupied), max(occupied)) if occupied else (0, -1)
                                for override in provider['size_overrides']:
                                    if ord(override['from']) <= cp <= ord(override['to']):
                                        left, right = override['left'], override['right']
                                        break
                                cropped = max(0, right - left + 1)
                                # Overrides may request a 16px cell from an 8px
                                # source row. Java's 32-bit LineData zero-fills
                                # those columns rather than wrapping shifts.
                                bits = [sum(1 << x for x in range(cropped)
                                            if 0 <= left + x < width and value & (1 << (width - 1 - left - x)))
                                        for value in rows]
                                glyphs[cp] = (float(cropped // 2 + 1), .5, 0.0, cropped, bits)
                else:
                    raise ValueError('unsupported font provider: ' + kind)
        visit('minecraft:default')
    return glyphs, sources, providers


def encode(glyphs):
    out = bytearray(b'MCF1' + struct.pack('<I', len(glyphs)))
    for cp, (advance, scale, top, width, rows) in sorted(glyphs.items()):
        out += struct.pack('<IfffBB', cp, advance, scale, top, width, len(rows))
        out += b''.join(struct.pack('<I', row) for row in rows)
    return bytes(out)


def main():
    parser = argparse.ArgumentParser(__doc__)
    parser.add_argument('--jar', type=Path, default=Path('work/client-26.3.jar'))
    parser.add_argument('--sources', type=Path, default=Path('work/mc-assets/font_source'))
    parser.add_argument('--metadata', type=Path, default=Path('work/_v263.json'))
    parser.add_argument('--output', type=Path, default=Path('work/mc-assets/font_cache.bin'))
    parser.add_argument('--fetch', action='store_true')
    args = parser.parse_args()
    if args.fetch:
        fetch_fonts(args.metadata, args.sources)
    glyphs, sources, providers = compile_font(args.jar, args.sources)
    raw = encode(glyphs)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_bytes(raw)
    manifest = dict(glyphs=len(glyphs), bytes=len(raw), sha256=hashlib.sha256(raw).hexdigest(),
                    sources=sources, providers=providers,
                    samples={ch: dict(advance=glyphs[ord(ch)][0], scale=glyphs[ord(ch)][1],
                                      top=glyphs[ord(ch)][2], width=glyphs[ord(ch)][3],
                                      lit=sum(row.bit_count() for row in glyphs[ord(ch)][4]))
                             for ch in 'abcABC你好♥123' if ord(ch) in glyphs})
    args.output.with_suffix('.json').write_text(json.dumps(manifest, indent=2, ensure_ascii=False) + '\n', encoding='utf8')
    print(json.dumps({key: manifest[key] for key in ('glyphs', 'bytes', 'sha256', 'samples')}, ensure_ascii=True, indent=2))


if __name__ == '__main__':
    main()
