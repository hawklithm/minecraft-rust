// Pinned 26.3 item component fixture exporter.
// Server jar SHA256: a362163eec5d1612d520772bc16e5b39c09e3b234fdc045f56bf544284ee8ae6
// Select exactly the modeled component codecs consumed by component_core.
// Run in the repository's bootstrapped Minecraft classpath, passing the JSON output path.
import io.netty.buffer.Unpooled;
import java.nio.file.*;
import java.util.*;
import com.google.gson.*;
import net.minecraft.core.*;
import net.minecraft.core.registries.*;
import net.minecraft.core.component.*;
import net.minecraft.data.registries.VanillaRegistries;
import net.minecraft.network.*;
import net.minecraft.util.HashOps;
import net.minecraft.nbt.NbtOps;
import net.minecraft.world.item.*;
import net.minecraft.world.item.component.UseRemainder;
import net.minecraft.network.chat.Component;

public class PrototypeFixturePotionScale {
    static <T> void include(DataComponentPatch.Builder builder, DataComponentMap defaults, DataComponentType<T> type) {
        T value = defaults.get(type);
        if (value != null) builder.set(type, value);
    }

    public static void main(String[] args) throws Exception {
        net.minecraft.SharedConstants.tryDetectVersion();
        net.minecraft.server.Bootstrap.bootStrap();
        var lookup = VanillaRegistries.createWorldLookup();
        BuiltInRegistries.DATA_COMPONENT_INITIALIZERS.build(lookup).forEach(DataComponentInitializers.PendingComponents::apply);
        List<Registry<?>> registries = new ArrayList<>();
        BuiltInRegistries.REGISTRY.forEach(registries::add);
        var access = new RegistryAccess.ImmutableRegistryAccess(registries).freeze();
        var selected = List.of(
            DataComponents.CUSTOM_DATA, DataComponents.MAX_STACK_SIZE, DataComponents.MAX_DAMAGE,
            DataComponents.DAMAGE, DataComponents.UNBREAKABLE, DataComponents.CUSTOM_NAME,
            DataComponents.ITEM_NAME, DataComponents.LORE, DataComponents.RARITY,
            DataComponents.ENCHANTMENTS, DataComponents.REPAIR_COST, DataComponents.FOOD,
            DataComponents.CONSUMABLE, DataComponents.USE_REMAINDER, DataComponents.USE_COOLDOWN,
            DataComponents.POTION_CONTENTS, DataComponents.POTION_DURATION_SCALE,
            DataComponents.STORED_ENCHANTMENTS
        );
        JsonArray result = new JsonArray();
        for (Item item : BuiltInRegistries.ITEM) {
            var builder = DataComponentPatch.builder();
            for (var type : selected) include(builder, item.components(), type);
            var patch = builder.build();
            var buf = new RegistryFriendlyByteBuf(Unpooled.buffer(), access);
            DataComponentPatch.STREAM_CODEC.encode(buf, patch);
            byte[] wire = new byte[buf.readableBytes()];
            buf.getBytes(buf.readerIndex(), wire);
            if (!DataComponentPatch.STREAM_CODEC.decode(buf).equals(patch) || buf.isReadable()) {
                throw new AssertionError(item.toString());
            }
            buf.release();
            JsonObject row = new JsonObject();
            row.addProperty("id", BuiltInRegistries.ITEM.getId(item));
            row.addProperty("key", BuiltInRegistries.ITEM.getKey(item).toString());
            row.addProperty("wire", HexFormat.of().formatHex(wire));
            result.add(row);
        }
        Files.writeString(Path.of(args[0]), new GsonBuilder().setPrettyPrinting().create().toJson(result));

        JsonArray normalization = new JsonArray();
        for (Item item : List.of(Items.STONE, Items.DIAMOND_SWORD, Items.POTION, Items.SPLASH_POTION,
                Items.TIPPED_ARROW, Items.LINGERING_POTION, Items.ENCHANTED_BOOK)) {
            var base = item.components();
            for (var type : selected) {
                var addBuilder = DataComponentPatch.builder();
                include(addBuilder, base, type);
                var added = addBuilder.build();
                var removed = DataComponentPatch.builder().remove(type).build();
                for (var patch : List.of(added, removed)) {
                    var map = PatchedDataComponentMap.fromPatch(base, patch);
                    JsonObject row = new JsonObject();
                    row.addProperty("key", BuiltInRegistries.ITEM.getKey(item).toString());
                    row.addProperty("component", BuiltInRegistries.DATA_COMPONENT_TYPE.getId(type));
                    row.addProperty("default_present", base.has(type));
                    row.addProperty("remove", patch == removed);
                    row.addProperty("normalized_empty", map.asPatch().isEmpty());
                    normalization.add(row);
                }
            }
        }
        Files.writeString(Path.of(args[0] + ".normalization.json"), new GsonBuilder().setPrettyPrinting().create().toJson(normalization));

        // Native network hashed-patch consumer: TypedDataComponent.encodeValue
        // under RegistryOps(HashOps.CRC32C_INSTANCE), the exact callback used by
        // HashedPatchMap on the client. Keep the template patch non-empty so the
        // fixture verifies the nested ItemStackTemplate codec shape as well.
        var remainderCases = new JsonArray();
        var registryHashOps = access.createSerializationContext(HashOps.CRC32C_INSTANCE);
        var registryNbtOps = access.createSerializationContext(NbtOps.INSTANCE);
        for (var template : List.of(
                new ItemStackTemplate(Items.GLASS_BOTTLE),
                new ItemStackTemplate(Items.GLASS_BOTTLE.builtInRegistryHolder(), 2,
                    DataComponentPatch.builder()
                        .set(DataComponents.CUSTOM_NAME, Component.literal("nested remainder"))
                        .remove(DataComponents.UNBREAKABLE)
                        .build()))) {
            var remainder = new UseRemainder(template);
            var typed = new TypedDataComponent<>(DataComponents.USE_REMAINDER, remainder);
            var wrapper = DataComponents.USE_REMAINDER.codec().encodeStart(registryNbtOps, remainder).getOrThrow();
            var outerPatch = DataComponentPatch.builder().set(DataComponents.USE_REMAINDER, remainder).build();
            var buf = new RegistryFriendlyByteBuf(Unpooled.buffer(), access);
            DataComponentPatch.STREAM_CODEC.encode(buf, outerPatch);
            byte[] wire = new byte[buf.readableBytes()];
            buf.getBytes(buf.readerIndex(), wire);
            buf.release();
            var row = new JsonObject();
            row.addProperty("item", BuiltInRegistries.ITEM.getId(template.item().value()));
            row.addProperty("count", template.count());
            row.addProperty("persistent_snbt", wrapper.toString());
            row.addProperty("wire_hex", HexFormat.of().formatHex(wire));
            row.addProperty("hash_crc32c", typed.encodeValue(registryHashOps).getOrThrow().asInt());
            remainderCases.add(row);
        }
        Files.writeString(Path.of(args[0] + ".use-remainder-hash.json"),
            new GsonBuilder().setPrettyPrinting().create().toJson(remainderCases));
        System.out.println("official prototypes=" + result.size() + " normalization=" + normalization.size());
    }
}
