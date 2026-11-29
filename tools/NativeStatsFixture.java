// Factual test vectors from the pinned Java 26.3 server, protocol 777.
// Server jar SHA256: a362163eec5d1612d520772bc16e5b39c09e3b234fdc045f56bf544284ee8ae6.
import com.google.gson.*;
import java.nio.file.*;
import java.util.Set;
import net.minecraft.SharedConstants;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.server.Bootstrap;
import net.minecraft.stats.*;
import net.minecraft.world.entity.EntityTypes;
import net.minecraft.world.item.Items;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.Block;

public class NativeStatsFixture {
    private static final class Counter extends ServerStatsCounter {
        Counter(Path absentFile) { super(null, absentFile); }
        JsonElement json() { return toJson(); }
    }

    private static JsonArray dirty(Counter counter) throws Exception {
        var method = ServerStatsCounter.class.getDeclaredMethod("getDirty");
        method.setAccessible(true);
        @SuppressWarnings("unchecked")
        Set<Stat<?>> stats = (Set<Stat<?>>) method.invoke(counter);
        var names = stats.stream().map(Stat::getName).sorted().toList();
        JsonArray result = new JsonArray();
        names.forEach(result::add);
        return result;
    }

    public static void main(String[] args) throws Exception {
        if (args.length < 2 || args.length > 3) throw new IllegalArgumentException("Expected fixture, server registry and optional client registry output paths");
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        Path output = Path.of(args[0]);
        Path absent = output.resolveSibling("native-stats-fixture-absent.json");
        if (Files.exists(absent)) throw new IllegalStateException("Fixture probe must not exist");
        Counter counter = new Counter(absent);
        JsonObject root = new JsonObject();
        root.addProperty("protocol", 777);
        root.add("initial_dirty", dirty(counter));
        counter.increment(null, Stats.ITEM_USED.get(Items.APPLE), 1);
        counter.increment(null, Stats.ITEM_USED.get(Items.BREAD), 2);
        counter.increment(null, Stats.CUSTOM.get(Stats.JUMP), 3);
        counter.increment(null, Stats.BLOCK_MINED.get(Blocks.STONE), 4);
        counter.increment(null, Stats.ENTITY_KILLED.get(EntityTypes.PIG), 5);
        root.add("native_json", counter.json());
        root.add("changed_dirty", dirty(counter));
        root.add("drained_dirty", dirty(counter));
        counter.markAllDirty();
        root.add("marked_all_dirty", dirty(counter));

        JsonArray increments = new JsonArray();
        for (int[] pair : new int[][] {{0, 1}, {Integer.MAX_VALUE, 1},
                {7, -8}, {Integer.MIN_VALUE, -1}}) {
            StatsCounter values = new StatsCounter();
            Stat<?> stat = Stats.ITEM_USED.get(Items.APPLE);
            values.setValue(null, stat, pair[0]);
            values.increment(null, stat, pair[1]);
            JsonObject row = new JsonObject();
            row.addProperty("before", pair[0]);
            row.addProperty("increment", pair[1]);
            row.addProperty("after", values.getValue(stat));
            increments.add(row);
        }
        root.add("increments", increments);
        JsonObject ids = new JsonObject();
        ids.addProperty("used_type", BuiltInRegistries.STAT_TYPE.getId(Stats.ITEM_USED));
        ids.addProperty("apple", BuiltInRegistries.ITEM.getId(Items.APPLE));
        ids.addProperty("bread", BuiltInRegistries.ITEM.getId(Items.BREAD));
        root.add("raw_ids", ids);
        JsonArray formats = new JsonArray();
        StatFormatter[] formatters = {StatFormatter.DEFAULT, StatFormatter.DIVIDE_BY_TEN,
            StatFormatter.DISTANCE, StatFormatter.TIME};
        String[] formatterNames = {"default", "divide_by_ten", "distance", "time"};
        for (int f = 0; f < formatters.length; f++) {
            for (int value : new int[] {-1, 0, 1, 10, 50, 51, 600, 601, 1000, 50000, 50001,
                    36000, 864000, 315360000, Integer.MAX_VALUE}) {
                JsonObject row = new JsonObject();
                row.addProperty("formatter", formatterNames[f]);
                row.addProperty("value", value);
                row.addProperty("text", formatters[f].format(value));
                formats.add(row);
            }
        }
        root.add("formatters", formats);
        JsonObject registries = new JsonObject();
        registries.addProperty("protocol", 777);
        JsonArray types = new JsonArray();
        for (StatType<?> type : BuiltInRegistries.STAT_TYPE) {
            JsonObject row = new JsonObject();
            row.addProperty("id", BuiltInRegistries.STAT_TYPE.getId(type));
            row.addProperty("name", BuiltInRegistries.STAT_TYPE.getKey(type).toString());
            row.addProperty("value_registry", type.getRegistry().key().identifier().toString());
            types.add(row);
        }
        registries.add("stat_types", types);
        JsonArray custom = new JsonArray();
        for (var value : Stats.CUSTOM.getRegistry()) {
            JsonObject row = new JsonObject();
            row.addProperty("id", Stats.CUSTOM.getRegistry().getId(value));
            row.addProperty("name", value.toString());
            custom.add(row);
        }
        registries.add("custom_stats", custom);
        Files.createDirectories(output.toAbsolutePath().getParent());
        Files.writeString(output, new GsonBuilder().setPrettyPrinting().create().toJson(root) + "\n");
        Path registryOutput = Path.of(args[1]);
        Files.createDirectories(registryOutput.toAbsolutePath().getParent());
        Files.writeString(registryOutput, new GsonBuilder().setPrettyPrinting().create().toJson(registries) + "\n");
        if (args.length == 3) {
            JsonObject client = new JsonObject();
            client.addProperty("protocol", 777);
            client.add("stat_types", types);
            JsonArray clientCustom = new JsonArray();
            for (var value : Stats.CUSTOM.getRegistry()) {
                var stat = Stats.CUSTOM.get(value);
                String kind = null;
                for (int f = 0; f < formatters.length; f++) {
                    if (stat.format(123456).equals(formatters[f].format(123456))) kind = formatterNames[f];
                }
                if (kind == null) throw new IllegalStateException("Unknown native formatter: " + value);
                JsonObject row = new JsonObject();
                row.addProperty("id", Stats.CUSTOM.getRegistry().getId(value));
                row.addProperty("name", value.toString());
                row.addProperty("formatter", kind);
                clientCustom.add(row);
            }
            client.add("custom_stats", clientCustom);
            JsonArray items = new JsonArray();
            for (var item : BuiltInRegistries.ITEM) {
                JsonObject row = new JsonObject();
                row.addProperty("id", BuiltInRegistries.ITEM.getId(item));
                row.addProperty("name", BuiltInRegistries.ITEM.getKey(item).toString());
                row.addProperty("description", item.getDescriptionId());
                row.addProperty("block", BuiltInRegistries.BLOCK.getId(Block.byItem(item)));
                row.addProperty("block_item", item instanceof net.minecraft.world.item.BlockItem);
                items.add(row);
            }
            client.add("items", items);
            JsonArray blockItems = new JsonArray();
            for (var block : BuiltInRegistries.BLOCK) blockItems.add(BuiltInRegistries.ITEM.getId(block.asItem()));
            client.add("block_items", blockItems);
            JsonArray blocks = new JsonArray();
            for (var block : BuiltInRegistries.BLOCK) {
                JsonObject row = new JsonObject();
                row.addProperty("id", BuiltInRegistries.BLOCK.getId(block));
                row.addProperty("item", BuiltInRegistries.ITEM.getId(block.asItem()));
                blocks.add(row);
            }
            client.add("blocks", blocks);
            JsonArray entities = new JsonArray();
            for (var entity : BuiltInRegistries.ENTITY_TYPE) {
                JsonObject row = new JsonObject();
                row.addProperty("id", BuiltInRegistries.ENTITY_TYPE.getId(entity));
                row.addProperty("name", BuiltInRegistries.ENTITY_TYPE.getKey(entity).toString());
                row.addProperty("description", entity.getDescriptionId());
                entities.add(row);
            }
            client.add("entities", entities);
            Path clientOutput = Path.of(args[2]);
            Files.createDirectories(clientOutput.toAbsolutePath().getParent());
            Files.writeString(clientOutput, new GsonBuilder().setPrettyPrinting().create().toJson(client) + "\n");
        }
    }
}
