import re, sys
sys.stdout.reconfigure(encoding="utf-8")
B = open(r"D:\workspace\re_minecraft\work\jadx-out\sources\net\minecraft\world\level\block\Blocks.java", encoding="utf-8").read()
lines = B.splitlines()
out = []
i = 0
while i < len(lines):
    m = re.search(r'\.lightLevel\(', lines[i])
    if not m:
        i += 1
        continue
    # balance the paren that opened at m.end()
    depth = 1
    buf = lines[i][m.end():]
    j = i
    while depth > 0:
        depth += buf.count("(") - buf.count(")")
        if depth > 0:
            j += 1
            if j >= len(lines):
                break
            buf += "\n" + lines[j]
    arg = buf.strip()
    if j > i:
        arg = arg[:400]
    # nearest preceding block constant on this or earlier lines
    prefix = "\n".join(lines[max(0, i - 3):i + 1])
    cm = re.findall(r'public static final Block (\w+) = register', prefix)
    owner = cm[-1] if cm else "?"
    out.append(f"L{i+1}\t{owner}\t{arg}")
    i = j + 1
with open(r"D:\workspace\re_minecraft\work\light_level_sites.txt", "w", encoding="utf-8") as f:
    f.write("\n".join(out) + "\n")
print("sites:", len(out))
