import java.io.FileWriter;
import java.io.PrintWriter;

import net.minecraft.SharedConstants;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.flag.FeatureFlagSet;
import net.minecraft.world.level.gamerules.GameRuleType;
import net.minecraft.world.level.gamerules.GameRule;
import net.minecraft.world.level.gamerules.GameRules;

/**
 * E112: dump the GAME_RULE registry — key identifier, type hint and the
 * serialized default value — for the Rust `game_rule_values` (CB 40) table.
 *
 * Row: {@code RULE <key> <bool|int> <default value string>}
 */
public final class DumpGameRules {
    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();

        String outPath = args.length > 0 ? args[0] : "gamerules.tsv";
        try (PrintWriter out = new PrintWriter(new FileWriter(outPath))) {
            // The List constructor skips the feature gates, so every
            // registered rule (including experimental ones) gets a default.
            GameRules defaults = new GameRules(BuiltInRegistries.GAME_RULE.stream().toList());
            for (GameRule<?> rule : BuiltInRegistries.GAME_RULE) {
                var key = BuiltInRegistries.GAME_RULE.getResourceKey(rule).orElseThrow();
                String name = key.identifier().toString();
                // `serialize` turns the value into the wire string (bool/int).
                // Raw types dodge the wildcard capture.
                @SuppressWarnings({"unchecked", "rawtypes"})
                GameRule raw = rule;
                String value = raw.serialize(defaults.get(raw));
                String type = rule.gameRuleType() == GameRuleType.BOOL ? "bool" : "int";
                out.println("RULE\t" + name + "\t" + type + "\t" + value);
            }
            System.out.println("rules=" + BuiltInRegistries.GAME_RULE.size());
        }
    }
}
