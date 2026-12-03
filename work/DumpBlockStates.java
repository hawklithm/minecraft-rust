import java.io.FileWriter;
import java.io.PrintWriter;
import java.util.Collection;

import net.minecraft.SharedConstants;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.state.BlockState;

/**
 * Dump the real 26.3 block-state registry so the Rust server can put
 * <em>state</em> ids on the wire instead of block ids.
 *
 * CB 5 `block_update` and the chunk section palettes both use
 * `Block.BLOCK_STATE_REGISTRY` ids (`ByteBufCodecs.idMapper`), so a Rust
 * server that sends block ids renders every multi-state block wrong on a
 * vanilla client.
 *
 * Output rows: {@code path<TAB>defaultStateId<TAB>stateCount}
 */
public final class DumpBlockStates {
    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();

        String outPath = args.length > 0 ? args[0] : "block_states.tsv";
        try (PrintWriter out = new PrintWriter(new FileWriter(outPath))) {
            int index = 0;
            for (Block block : BuiltInRegistries.BLOCK) {
                Collection<BlockState> possible = block.getStateDefinition().getPossibleStates();
                BlockState dflt = block.defaultBlockState();
                out.printf("%d\t%s\t%d\t%d%n",
                        index++,
                        BuiltInRegistries.BLOCK.getKey(block),
                        Block.getId(dflt),
                        possible.size());
            }
        }
        System.out.println("wrote " + outPath);
    }
}
