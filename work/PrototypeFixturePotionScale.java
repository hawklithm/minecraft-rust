// Pinned 26.3 item component fixture exporter.
// Server jar SHA256: a362163eec5d1612d520772bc16e5b39c09e3b234fdc045f56bf544284ee8ae6
// Select exactly the modeled component codecs consumed by component_core.
// Run in the repository's bootstrapped Minecraft classpath, passing the JSON output path.
import io.netty.buffer.Unpooled;
import java.nio.file.*;
import java.util.*;
import com.google.gson.*;
import com.google.common.hash.HashCode;
import net.minecraft.core.*;
import net.minecraft.core.registries.*;
import net.minecraft.core.component.*;
import net.minecraft.data.registries.VanillaRegistries;
import net.minecraft.network.*;
import net.minecraft.util.HashOps;
import net.minecraft.nbt.NbtOps;
import net.minecraft.nbt.Tag;
import net.minecraft.resources.Identifier;
import net.minecraft.resources.RegistryOps;
import com.mojang.serialization.JsonOps;
import net.minecraft.sounds.SoundEvent;
import net.minecraft.world.item.*;
import net.minecraft.world.item.component.AttackRange;
import net.minecraft.world.item.component.PiercingWeapon;
import net.minecraft.world.item.component.UseRemainder;
import net.minecraft.network.chat.Component;

public class PrototypeFixturePotionScale {
    static <T> void include(DataComponentPatch.Builder builder, DataComponentMap defaults, DataComponentType<T> type) {
        T value = defaults.get(type);
        if (value != null) builder.set(type, value);
    }

    static <T> JsonObject componentValueCase(String name, String item, DataComponentType<T> type, T value,
            RegistryOps<Tag> nbtOps, RegistryOps<HashCode> hashOps, RegistryAccess access) {
        JsonObject row = new JsonObject();
        row.addProperty("name", name);
        row.addProperty("item", item);
        row.addProperty("component", BuiltInRegistries.DATA_COMPONENT_TYPE.getKey(type).toString());
        var persistent = type.codec().encodeStart(nbtOps, value);
        if (persistent.result().isPresent()) {
            Tag persistentTag = persistent.getOrThrow();
            row.addProperty("persistent_snbt", persistentTag.toString());
            row.add("persistent_json", NbtOps.INSTANCE.convertTo(JsonOps.INSTANCE, persistentTag));
        }
        else row.addProperty("persistent_error", persistent.toString());
        var hash = new TypedDataComponent<>(type, value).encodeValue(hashOps);
        if (hash.result().isPresent()) row.addProperty("hash_crc32c", hash.getOrThrow().asInt());
        else row.addProperty("hash_error", hash.toString());
        var patch = DataComponentPatch.builder().set(type, value).build();
        var buffer = new RegistryFriendlyByteBuf(Unpooled.buffer(), access);
        DataComponentPatch.STREAM_CODEC.encode(buffer, patch);
        byte[] wire = new byte[buffer.readableBytes()];
        buffer.getBytes(buffer.readerIndex(), wire);
        buffer.release();
        row.addProperty("patch_wire_hex", HexFormat.of().formatHex(wire));
        return row;
    }

    static <T> JsonObject normalizationCase(String name, Item item, DataComponentType<T> type, T override,
            RegistryOps<Tag> nbtOps) {
        T defaultValue = item.components().get(type);
        if (defaultValue == null) throw new IllegalArgumentException("missing default " + name);
        DataComponentPatch defaultAddition = DataComponentPatch.builder().set(type, defaultValue).build();
        DataComponentPatch overrideAddition = DataComponentPatch.builder().set(type, override).build();
        DataComponentPatch removal = DataComponentPatch.builder().remove(type).build();
        JsonObject row = new JsonObject();
        row.addProperty("name", name);
        row.addProperty("item", BuiltInRegistries.ITEM.getKey(item).toString());
        row.addProperty("component", BuiltInRegistries.DATA_COMPONENT_TYPE.getKey(type).toString());
        row.addProperty("default_addition_snbt", DataComponentPatch.CODEC.encodeStart(nbtOps, defaultAddition).getOrThrow().toString());
        row.addProperty("default_addition_normalized_empty", PatchedDataComponentMap.fromPatch(item.components(), defaultAddition).asPatch().isEmpty());
        row.addProperty("override_addition_snbt", DataComponentPatch.CODEC.encodeStart(nbtOps, overrideAddition).getOrThrow().toString());
        row.addProperty("override_addition_normalized_snbt", DataComponentPatch.CODEC.encodeStart(nbtOps, PatchedDataComponentMap.fromPatch(item.components(), overrideAddition).asPatch()).getOrThrow().toString());
        row.addProperty("removal_snbt", DataComponentPatch.CODEC.encodeStart(nbtOps, removal).getOrThrow().toString());
        row.addProperty("removal_normalized_snbt", DataComponentPatch.CODEC.encodeStart(nbtOps, PatchedDataComponentMap.fromPatch(item.components(), removal).asPatch()).getOrThrow().toString());
        return row;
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
            DataComponents.PIERCING_WEAPON, DataComponents.ATTACK_RANGE,
            DataComponents.POTION_CONTENTS, DataComponents.POTION_DURATION_SCALE,
            DataComponents.STORED_ENCHANTMENTS
        );
        var normalizationSelected = selected.stream()
            .filter(type -> type != DataComponents.PIERCING_WEAPON && type != DataComponents.ATTACK_RANGE)
            .toList();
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
            for (var type : normalizationSelected) {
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

        JsonArray weaponComponentCases = new JsonArray();
        JsonArray weaponNormalizationCases = new JsonArray();
        var woodenPiercing = Items.WOODEN_SPEAR.components().get(DataComponents.PIERCING_WEAPON);
        var ironPiercing = Items.IRON_SPEAR.components().get(DataComponents.PIERCING_WEAPON);
        var directSound = Holder.direct(SoundEvent.createFixedRangeEvent(Identifier.parse("minecraft:test.direct_attack"), 7.25f));
        var piercingOverride = new PiercingWeapon(false, true,
            Optional.of(directSound), Optional.of(ironPiercing.hitSound().orElseThrow()));
        weaponComponentCases.add(componentValueCase("piercing_wood_default_reference_holders", "minecraft:wooden_spear",
            DataComponents.PIERCING_WEAPON, woodenPiercing, registryNbtOps, registryHashOps, access));
        weaponComponentCases.add(componentValueCase("piercing_iron_default_reference_holders", "minecraft:iron_spear",
            DataComponents.PIERCING_WEAPON, ironPiercing, registryNbtOps, registryHashOps, access));
        for (Item spear : List.of(Items.STONE_SPEAR, Items.COPPER_SPEAR, Items.GOLDEN_SPEAR, Items.DIAMOND_SPEAR, Items.NETHERITE_SPEAR)) {
            String itemKey = BuiltInRegistries.ITEM.getKey(spear).toString();
            String suffix = BuiltInRegistries.ITEM.getKey(spear).getPath();
            weaponComponentCases.add(componentValueCase("piercing_default_" + suffix, itemKey,
                DataComponents.PIERCING_WEAPON, spear.components().get(DataComponents.PIERCING_WEAPON), registryNbtOps, registryHashOps, access));
            weaponComponentCases.add(componentValueCase("attack_range_default_" + suffix, itemKey,
                DataComponents.ATTACK_RANGE, spear.components().get(DataComponents.ATTACK_RANGE), registryNbtOps, registryHashOps, access));
        }
        weaponComponentCases.add(componentValueCase("piercing_override_direct_and_reference_holders", "minecraft:wooden_spear",
            DataComponents.PIERCING_WEAPON, piercingOverride, registryNbtOps, registryHashOps, access));
        weaponNormalizationCases.add(normalizationCase("piercing_wood_default_override_remove", Items.WOODEN_SPEAR,
            DataComponents.PIERCING_WEAPON, piercingOverride, registryNbtOps));

        var woodenRange = Items.WOODEN_SPEAR.components().get(DataComponents.ATTACK_RANGE);
        var ironRange = Items.IRON_SPEAR.components().get(DataComponents.ATTACK_RANGE);
        var rangeOverride = new AttackRange(0.5f, 6.25f, 1.0f, 7.0f, 0.5f, 1.5f);
        var rangeZeroBoundary = new AttackRange(0.0f, 0.0f, 0.0f, 0.0f, 0.0f, 0.0f);
        var rangeBoundary = new AttackRange(0.0f, 64.0f, 0.0f, 64.0f, 1.0f, 2.0f);
        var rangeNegativeZero = new AttackRange(-0.0f, 3.0f, 0.0f, 5.0f, 0.3f, 1.0f);
        var rangeOutOfBounds = new AttackRange(0.0f, 64.01f, 0.0f, 5.0f, 0.3f, 1.0f);
        weaponComponentCases.add(componentValueCase("attack_range_wood_default", "minecraft:wooden_spear",
            DataComponents.ATTACK_RANGE, woodenRange, registryNbtOps, registryHashOps, access));
        weaponComponentCases.add(componentValueCase("attack_range_iron_default", "minecraft:iron_spear",
            DataComponents.ATTACK_RANGE, ironRange, registryNbtOps, registryHashOps, access));
        weaponComponentCases.add(componentValueCase("attack_range_override", "minecraft:wooden_spear",
            DataComponents.ATTACK_RANGE, rangeOverride, registryNbtOps, registryHashOps, access));
        weaponComponentCases.add(componentValueCase("attack_range_inclusive_boundaries", "minecraft:wooden_spear",
            DataComponents.ATTACK_RANGE, rangeBoundary, registryNbtOps, registryHashOps, access));
        weaponComponentCases.add(componentValueCase("attack_range_zero_boundaries", "minecraft:wooden_spear",
            DataComponents.ATTACK_RANGE, rangeZeroBoundary, registryNbtOps, registryHashOps, access));
        weaponComponentCases.add(componentValueCase("attack_range_negative_zero_rejected", "minecraft:wooden_spear",
            DataComponents.ATTACK_RANGE, rangeNegativeZero, registryNbtOps, registryHashOps, access));
        weaponComponentCases.add(componentValueCase("attack_range_over_max_rejected", "minecraft:wooden_spear",
            DataComponents.ATTACK_RANGE, rangeOutOfBounds, registryNbtOps, registryHashOps, access));
        weaponNormalizationCases.add(normalizationCase("attack_range_wood_default_override_remove", Items.WOODEN_SPEAR,
            DataComponents.ATTACK_RANGE, rangeOverride, registryNbtOps));
        JsonObject weaponOracle = new JsonObject();
        weaponOracle.addProperty("pinned_server_jar_sha256", "a362163eec5d1612d520772bc16e5b39c09e3b234fdc045f56bf544284ee8ae6");
        weaponOracle.addProperty("java_runtime_version", System.getProperty("java.runtime.version"));
        weaponOracle.add("values", weaponComponentCases);
        weaponOracle.add("normalization", weaponNormalizationCases);
        Files.writeString(Path.of(args[0] + ".piercing-attack-range.json"),
            new GsonBuilder().setPrettyPrinting().create().toJson(weaponOracle));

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
