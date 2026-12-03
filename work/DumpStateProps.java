import java.io.FileWriter;
import java.io.PrintWriter;
import java.util.Collection;
import java.util.Map;

import net.minecraft.SharedConstants;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.Property;

/**
 * E97: dump每 block 的 state 属性定义，供 Rust 侧算 `(block, props) -> state id`。
 *
 * 每行两种：
 * <pre>
 * PROPS  {@code <block>} \t {@code <prop>=v1,v2,...} \t ...
 * SAMPLE {@code <block>} \t {@code <stateId>} \t {@code <prop>=value} \t ...
 * </pre>
 *
 * SAMPLE 只取每个方块前 4 个 state，用来验证"state id = base + 属性笛卡尔积下标"
 * 这个假设（最后一个属性变化最快）。
 */
public final class DumpStateProps {
    /** `Property#getName(T)` needs the concrete type; the dumper walks raw values. */
    @SuppressWarnings({"rawtypes", "unchecked"})
    private static String vn(Property p, Comparable v) {
        return p.getName(v);
    }

    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();

        String outPath = args.length > 0 ? args[0] : "state_props.tsv";
        try (PrintWriter out = new PrintWriter(new FileWriter(outPath))) {
            int blocks = 0;
            int states = 0;
            for (Block block : BuiltInRegistries.BLOCK) {
                String name = BuiltInRegistries.BLOCK.getKey(block).toString();
                var def = block.getStateDefinition();
                Collection<Property<?>> props = def.getProperties();
                if (props.isEmpty()) {
                    continue;
                }
                blocks++;
                StringBuilder sb = new StringBuilder("PROPS\t").append(name);
                for (Property<?> p : props) {
                    sb.append('\t').append(p.getName()).append('=');
                    boolean first = true;
                    for (Comparable<?> v : p.getPossibleValues()) {
                        if (!first) {
                            sb.append(',');
                        }
                        first = false;
                        sb.append(vn(p, v));
                    }
                }
                out.println(sb);

                int i = 0;
                for (BlockState st : def.getPossibleStates()) {
                    states++;
                    if (i++ >= 4) {
                        continue;
                    }
                    StringBuilder s2 = new StringBuilder("SAMPLE\t").append(name)
                            .append('\t').append(Block.getId(st));
                    st.getValues().forEach(val -> {
                        s2.append('\t').append(val.property().getName()).append('=')
                                .append(vn(val.property(), val.value()));
                    });
                    out.println(s2);
                }
            }
            System.out.println("blocks with props: " + blocks + ", states: " + states);
        }
        System.out.println("wrote " + outPath);
    }
}
