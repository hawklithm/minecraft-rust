import argparse
import concurrent.futures
import difflib
import hashlib
import json
import subprocess
from pathlib import Path

REPO = Path('D:/workspace/re_minecraft')
RUSTFMT = 'E:/dev-cache/rustup/toolchains/stable-x86_64-pc-windows-msvc/bin/rustfmt.exe'
OWNED = {'rust_client/src/game.rs', 'rust_client/src/lib.rs', 'rust_client/src/renderer/window.rs'}

def normalize(data):
    return data.replace(b'\r\n', b'\n')

def formatted(data):
    result = subprocess.run([RUSTFMT, '--edition', '2021', '--emit', 'stdout', '--config', 'skip_children=true'], input=data, stdout=subprocess.PIPE, stderr=subprocess.PIPE, cwd=REPO)
    return normalize(result.stdout) if result.returncode == 0 else None

def inspect(path, apply):
    head = subprocess.check_output(['git', 'show', 'HEAD:' + path], cwd=REPO)
    current = (REPO / path).read_bytes()
    expected = formatted(current)
    if expected is None:
        return dict(path=path, result='UNPROVEN_PARSE_FAILURE')
    if formatted(head) == expected:
        replacement = head
        result = 'PROVEN_FORMAT_ONLY'
        kept = 0
    elif path in OWNED:
        old = normalize(head).decode('utf-8').splitlines(keepends=True)
        new = normalize(current).decode('utf-8').splitlines(keepends=True)
        operations = difflib.SequenceMatcher(None, old, new, autojunk=False).get_opcodes()
        changed = [i for i, op in enumerate(operations) if op[0] != 'equal']
        reverted = set()

        def candidate(revert):
            return ''.join(''.join(old[a:b] if i in revert else new[c:d])
                for i, (_, a, b, c, d) in enumerate(operations)).encode('utf-8')

        def reduce_batch(indices):
            if not indices:
                return
            attempt = reverted.union(indices)
            if formatted(candidate(attempt)) == expected:
                reverted.update(indices)
            elif len(indices) > 1:
                middle = len(indices) // 2
                reduce_batch(indices[:middle])
                reduce_batch(indices[middle:])

        reduce_batch(changed)
        replacement = candidate(reverted)
        assert formatted(replacement) == expected
        result = 'PROVEN_EQUIVALENT_MINIMIZED_OWNED_DIFF'
        kept = len(changed) - len(reverted)
    else:
        return dict(path=path, result='UNPROVEN_NON_FORMAT_CHANGE_PRESERVED')

    assert formatted(replacement) == expected
    if apply:
        # Recheck the exact bytes observed before writing, preserving concurrent edits.
        assert (REPO / path).read_bytes() == current, 'Concurrent modification: ' + path
        (REPO / path).write_bytes(replacement)
    return dict(path=path, result=result, applied=apply, kept_change_groups=kept,
        before_sha256=hashlib.sha256(current).hexdigest(), after_sha256=hashlib.sha256(replacement).hexdigest())

if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--apply', action='store_true')
    args = parser.parse_args()
    paths = subprocess.check_output(['git', 'diff', '--name-only', '--', 'rust_client'], cwd=REPO, text=True).splitlines()
    paths = [p for p in paths if p.endswith('.rs')]
    with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
        rows = list(pool.map(lambda p: inspect(p, args.apply), paths))
    receipt = dict(method='Each restored candidate must have byte-identical normalized rustfmt stdout to the original current file; no source backups created.', applied=args.apply, files=rows)
    target = Path(__file__).with_name('audio_formatting_cleanup_receipt' + ('_applied' if args.apply else '_dry') + '.json')
    target.write_text(json.dumps(receipt, indent=2) + '\n', encoding='utf-8')
    print(json.dumps(dict(receipt=str(target), counts={result:sum(r['result'] == result for r in rows) for result in sorted({r['result'] for r in rows})})))
