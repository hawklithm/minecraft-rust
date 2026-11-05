import re, sys
sys.stdout.reconfigure(encoding="utf-8")
P = r"D:\workspace\re_minecraft\work\jadx-out\sources\net\minecraft\network\protocol\game\GamePacketTypes.java"
S = open(P, encoding="utf-8").read()
cb = re.findall(r'createClientbound\("([^"]+)"\)', S)
sb = re.findall(r'createServerbound\("([^"]+)"\)', S)
print("clientbound:", len(cb), "serverbound:", len(sb))
with open(r"D:\workspace\re_minecraft\work\game_packets_full.txt", "w", encoding="utf-8") as f:
    for i, n in enumerate(cb):
        f.write(f"C\t{i}\t{n}\n")
    for i, n in enumerate(sb):
        f.write(f"S\t{i}\t{n}\n")
# sanity: check the file's declaration order actually interleaves? GamePacketTypes declares
# clientbound block then serverbound block — verify by line positions
cl = [m.start() for m in re.finditer(r'createClientbound\(', S)]
sl = [m.start() for m in re.finditer(r'createServerbound\(', S)]
print("first cb at", cl[0] if cl else None, "first sb at", sl[0] if sl else None)
print("cb range:", min(cl), max(cl), "sb range:", min(sl), max(sl))
