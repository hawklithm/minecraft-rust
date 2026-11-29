// Native Java 26.3 / protocol 777, server jar SHA256
// a362163eec5d1612d520772bc16e5b39c09e3b234fdc045f56bf544284ee8ae6.
// Contains synthetic test keys only. Pass the output JSON path on the command line.
import com.google.gson.*;
import io.netty.buffer.Unpooled;
import java.math.BigInteger;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.security.*;
import java.security.interfaces.RSAPublicKey;
import java.util.HexFormat;
import javax.crypto.spec.SecretKeySpec;
import net.minecraft.network.FriendlyByteBuf;
import net.minecraft.network.protocol.login.*;
import net.minecraft.util.Crypt;

public class NativeLoginCryptoFixture {
    static String hex(byte[] value) { return HexFormat.of().formatHex(value); }
    static byte[] wire(ClientboundHelloPacket packet) {
        var buf = new FriendlyByteBuf(Unpooled.buffer());
        ClientboundHelloPacket.STREAM_CODEC.encode(buf, packet);
        byte[] result = new byte[buf.readableBytes()]; buf.readBytes(result); buf.release();
        return result;
    }
    static byte[] wire(ServerboundKeyPacket packet) {
        var buf = new FriendlyByteBuf(Unpooled.buffer());
        ServerboundKeyPacket.STREAM_CODEC.encode(buf, packet);
        byte[] result = new byte[buf.readableBytes()]; buf.readBytes(result); buf.release();
        return result;
    }
    public static void main(String[] args) throws Exception {
        var pair = Crypt.generateKeyPair();
        byte[] key = HexFormat.of().parseHex("000102030405060708090a0b0c0d0e0f");
        byte[] challenge = HexFormat.of().parseHex("10203040");
        var secret = new SecretKeySpec(key, "AES");
        byte[] plaintext = "two frames: \u0001\u0000 + Minecraft 26.3 encrypted stream".getBytes(StandardCharsets.UTF_8);
        var enc = Crypt.getCipher(1, secret);
        byte[] ciphertext = enc.doFinal(plaintext);
        if (!java.util.Arrays.equals(Crypt.getCipher(2, secret).doFinal(ciphertext), plaintext)) throw new AssertionError();
        JsonObject out = new JsonObject();
        out.addProperty("native_rsa_bits", ((RSAPublicKey) pair.getPublic()).getModulus().bitLength());
        out.addProperty("public_spki", hex(pair.getPublic().getEncoded()));
        out.addProperty("synthetic_private_pkcs8", hex(pair.getPrivate().getEncoded()));
        out.addProperty("shared_secret", hex(key));
        out.addProperty("challenge", hex(challenge));
        out.addProperty("plaintext", hex(plaintext));
        out.addProperty("ciphertext", hex(ciphertext));
        out.addProperty("clientbound_hello", hex(wire(new ClientboundHelloPacket("", pair.getPublic().getEncoded(), challenge, true))));
        out.addProperty("serverbound_key", hex(wire(new ServerboundKeyPacket(secret, pair.getPublic(), challenge))));
        out.addProperty("shared_secret", hex(key));
        out.addProperty("challenge", hex(challenge));
        out.addProperty("plaintext", hex(plaintext));
        out.addProperty("ciphertext", hex(ciphertext));
        out.addProperty("hello_wire", hex(wire(new ClientboundHelloPacket("", pair.getPublic().getEncoded(), challenge, true))));
        out.addProperty("key_wire", hex(wire(new ServerboundKeyPacket(secret, pair.getPublic(), challenge))));
        JsonArray hashes = new JsonArray();
        var ids = new java.util.ArrayList<>(java.util.List.of("", "Notch", "jeb_", "\u00e9", "\u6d4b\u8bd5"));
        boolean positive = false, negative = false;
        for (int i = 0; i < ids.size(); i++) {
            String id = ids.get(i);
            JsonObject row = new JsonObject(); row.addProperty("server_id", id);
            String hash = new BigInteger(Crypt.digestData(id, pair.getPublic(), secret)).toString(16);
            positive |= !hash.startsWith("-"); negative |= hash.startsWith("-");
            row.addProperty("signed_hash", hash);
            hashes.add(row);
            if (i == ids.size() - 1 && (!positive || !negative)) {
                if (i > 256) throw new AssertionError("missing signed digest coverage");
                ids.add("case" + i);
            }
        }
        out.add("session_hashes", hashes);
        var mapper = com.mojang.authlib.minecraft.client.ObjectMapper.create();
        var join = new com.mojang.authlib.services.request.JoinMinecraftServerRequest(
            "synthetic-test-token", java.util.UUID.fromString("11111111-1111-1111-1111-111111111111"), "-abc");
        out.add("native_join_request", JsonParser.parseString(mapper.writeValueAsString(join)));
        var empty = com.mojang.authlib.services.response.discovery.Endpoints.empty();
        var session = new com.mojang.authlib.services.response.discovery.Endpoints(java.util.Map.of(
            "join", new com.mojang.authlib.services.response.discovery.Endpoint("https://example.invalid/join"),
            "verify", new com.mojang.authlib.services.response.discovery.Endpoint("https://example.invalid/verify")));
        var discovery = new com.mojang.authlib.services.response.discovery.DiscoveryResponse("prod", "minecraft",
            new com.mojang.authlib.services.response.discovery.Discovery("minecraft", empty, session, empty, empty, empty));
        out.add("native_discovery_shape", JsonParser.parseString(mapper.writeValueAsString(discovery)));
        Files.writeString(Path.of(args[0]), new GsonBuilder().setPrettyPrinting().create().toJson(out));
    }
}
