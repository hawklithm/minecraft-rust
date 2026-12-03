// Direct 26.3 oracle for SpreadingSnowyBlock.canStayAlive.
// This method is private in the pinned jar; reflection keeps the fixture tied
// to the exact production decision instead of restating its bytecode.
import net.minecraft.SharedConstants;
import net.minecraft.core.BlockPos;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.level.LevelReader;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.SpreadingSnowyBlock;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.Property;

import java.io.DataOutputStream;
import java.lang.reflect.InvocationHandler;
import java.lang.reflect.Method;
import java.lang.reflect.Proxy;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Arrays;

public final class GrassCanStayExporter {
    private static final int STATE_COUNT = 35_723;
    private static final int PROTOCOL = 777;
    private static final int ROW_BYTES = (STATE_COUNT + 7) / 8;

    private static String blockKey(Block block) {
        return String.valueOf(BuiltInRegistries.BLOCK.getKey(block));
    }

    private static boolean canStay(
            Method method, BlockState grassState, BlockState aboveState, LevelReader reader
    ) throws Exception {
        try {
            return (boolean) method.invoke(null, grassState, reader, BlockPos.ZERO);
        } catch (java.lang.reflect.InvocationTargetException error) {
            Throwable cause = error.getCause();
            if (cause instanceof Exception exception) throw exception;
            throw new RuntimeException(cause);
        }
    }

    private static byte[][] buildRows(BlockState[] states, BlockState[] grassStates, Method method)
            throws Exception {
        BlockState[] currentAbove = new BlockState[1];
        InvocationHandler handler = (proxy, called, args) -> {
            if (called.getName().equals("getBlockState")) return currentAbove[0];
            Class<?> type = called.getReturnType();
            if (type == boolean.class) return false;
            if (type == int.class) return 0;
            if (type == long.class) return 0L;
            if (type == float.class) return 0.0f;
            if (type == double.class) return 0.0d;
            return null;
        };
        LevelReader reader = (LevelReader) Proxy.newProxyInstance(
                LevelReader.class.getClassLoader(), new Class<?>[] {LevelReader.class}, handler);

        byte[][] rows = new byte[grassStates.length][ROW_BYTES];
        for (int stateId = 0; stateId < states.length; stateId++) {
            BlockState above = states[stateId];
            currentAbove[0] = above;
            for (int row = 0; row < grassStates.length; row++) {
                if (canStay(method, grassStates[row], above, reader)) {
                    rows[row][stateId >>> 3] |= (byte) (1 << (7 - (stateId & 7)));
                }
            }
        }
        return rows;
    }

    private static int exactId(BlockState state) {
        int id = Block.getId(state);
        if (id < 0 || id >= STATE_COUNT) throw new IllegalStateException("invalid state id " + id + ": " + state);
        return id;
    }

    @SuppressWarnings({"rawtypes", "unchecked"})
    private static boolean propertyEquals(BlockState state, String name, String expected) {
        Property property = state.getBlock().getStateDefinition().getProperty(name);
        return property != null && expected.equals(property.getName(state.getValue(property)));
    }

    private static boolean bit(byte[] row, int stateId) {
        return (row[stateId >>> 3] & (1 << (7 - (stateId & 7)))) != 0;
    }

    private static void verifyFixtures(BlockState[] states, BlockState[] grassStates, byte[][] rows) {
        int[] fixtureIds = {0, 1, 5_474, 15_180, 7_416, 7_415, 8_589};
        Block[] fixtureBlocks = {Blocks.AIR, Blocks.STONE, Blocks.OAK_STAIRS, Blocks.OAK_SLAB,
                Blocks.OAK_WALL_SIGN, Blocks.OAK_WALL_SIGN, Blocks.SNOW};
        for (int i = 0; i < fixtureIds.length; i++) {
            if (states[fixtureIds[i]].getBlock() != fixtureBlocks[i]) {
                throw new IllegalStateException("fixture state id changed: " + fixtureIds[i] + " -> " + states[fixtureIds[i]]);
            }
        }
        if (!propertyEquals(states[5_474], "facing", "north")
                || !propertyEquals(states[5_474], "half", "bottom")
                || !propertyEquals(states[5_474], "shape", "straight")
                || !propertyEquals(states[5_474], "waterlogged", "false")
                || !propertyEquals(states[15_180], "type", "bottom")
                || !propertyEquals(states[15_180], "waterlogged", "false")
                || !propertyEquals(states[7_416], "facing", "north")
                || !propertyEquals(states[7_416], "waterlogged", "false")
                || !propertyEquals(states[7_415], "facing", "north")
                || !propertyEquals(states[7_415], "waterlogged", "true")
                || !propertyEquals(states[8_589], "layers", "1")) {
            throw new IllegalStateException("a canStayAlive fixture no longer has its pinned property values");
        }
        boolean[] expected = {true, false, false, false, true, false, true};
        for (int grassRow = 0; grassRow < grassStates.length; grassRow++) {
            if (exactId(grassStates[grassRow]) != (grassRow == 0 ? 9 : 8)) {
                throw new IllegalStateException("grass snowy state ID changed: " + grassStates[grassRow]);
            }
            for (int i = 0; i < fixtureIds.length; i++) {
                if (bit(rows[grassRow], fixtureIds[i]) != expected[i]) {
                    throw new IllegalStateException("canStayAlive fixture mismatch: grass=" + grassStates[grassRow]
                            + " above=" + states[fixtureIds[i]]);
                }
            }
        }
    }

    public static void main(String[] args) throws Exception {
        if (args.length != 2) throw new IllegalArgumentException("usage: GrassCanStayExporter <output.bin> <jar-sha256-hex>");
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        if (!SharedConstants.getCurrentVersion().name().equals("26.3")) {
            throw new IllegalStateException("expected pinned 26.3, got " + SharedConstants.getCurrentVersion().name());
        }

        Method canStay = SpreadingSnowyBlock.class.getDeclaredMethod(
                "canStayAlive", BlockState.class, LevelReader.class, BlockPos.class);
        canStay.setAccessible(true);

        BlockState defaultGrass = Blocks.GRASS_BLOCK.defaultBlockState();
        @SuppressWarnings("unchecked")
        Property<Boolean> snowy = (Property<Boolean>) Blocks.GRASS_BLOCK.getStateDefinition().getProperty("snowy");
        if (snowy == null) throw new IllegalStateException("grass_block lacks snowy property");
        BlockState[] grassStates = {
                defaultGrass.setValue(snowy, false),
                defaultGrass.setValue(snowy, true)
        };

        BlockState[] states = new BlockState[STATE_COUNT];
        for (Block block : BuiltInRegistries.BLOCK) {
            for (BlockState state : block.getStateDefinition().getPossibleStates()) {
                int id = exactId(state);
                if (states[id] != null) throw new IllegalStateException("duplicate native state id " + id);
                states[id] = state;
            }
        }
        if (Arrays.stream(states).anyMatch(state -> state == null)) {
            throw new IllegalStateException("native block-state registry has an ID gap");
        }
        int falseGrassId = exactId(grassStates[0]);
        int trueGrassId = exactId(grassStates[1]);
        byte[][] rows = buildRows(states, grassStates, canStay);
        verifyFixtures(states, grassStates, rows);

        byte[] jarSha = java.util.HexFormat.of().parseHex(args[1]);
        if (jarSha.length != 32) throw new IllegalArgumentException("jar SHA-256 must be 32 bytes");
        Path output = Path.of(args[0]);
        Files.createDirectories(output.toAbsolutePath().getParent());
        try (DataOutputStream data = new DataOutputStream(Files.newOutputStream(output))) {
            data.writeBytes("GCS1");
            data.writeInt(PROTOCOL);
            data.writeInt(STATE_COUNT);
            data.writeInt(falseGrassId);
            data.writeInt(trueGrassId);
            data.writeInt(ROW_BYTES);
            data.write(jarSha);
            for (byte[] row : rows) data.write(row);
        }
        System.out.printf("version=%s states=%d grass_false=%d grass_true=%d row_bytes=%d bytes=%d%n",
                SharedConstants.getCurrentVersion().name(), STATE_COUNT, falseGrassId, trueGrassId,
                ROW_BYTES, Files.size(output));
    }
}
