import java.io.FileWriter;
import java.io.PrintWriter;

import net.minecraft.SharedConstants;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.item.crafting.display.RecipeDisplay;
import net.minecraft.world.item.crafting.display.SlotDisplay;
import net.minecraft.world.item.crafting.RecipeBookCategory;

/**
 * E119: dump the three registries the recipe-book packets (CB 75/136/64)
 * dispatch on — RECIPE_DISPLAY / SLOT_DISPLAY / RECIPE_BOOK_CATEGORY —
 * identifier + wire id for the Rust `recipe_book_data` table.
 *
 * Rows:
 *   {@code RDISP <id> <identifier>}   — RecipeDisplay.Type dispatch ids
 *   {@code SDISP <id> <identifier>}   — SlotDisplay.Type dispatch ids
 *   {@code RCAT  <id> <identifier>}   — RecipeBookCategory registry ids
 */
public final class DumpRecipeBook {
    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();

        String outPath = args.length > 0 ? args[0] : "recipe_book.tsv";
        try (PrintWriter out = new PrintWriter(new FileWriter(outPath))) {
            int rdisp = 0;
            for (RecipeDisplay.Type<?> type : BuiltInRegistries.RECIPE_DISPLAY) {
                var key = BuiltInRegistries.RECIPE_DISPLAY.getResourceKey(type).orElseThrow();
                out.println("RDISP\t" + rdisp + "\t" + key.identifier().toString());
                rdisp++;
            }
            int sdisp = 0;
            for (SlotDisplay.Type<?> type : BuiltInRegistries.SLOT_DISPLAY) {
                var key = BuiltInRegistries.SLOT_DISPLAY.getResourceKey(type).orElseThrow();
                out.println("SDISP\t" + sdisp + "\t" + key.identifier().toString());
                sdisp++;
            }
            int rcat = 0;
            for (RecipeBookCategory category : BuiltInRegistries.RECIPE_BOOK_CATEGORY) {
                var key = BuiltInRegistries.RECIPE_BOOK_CATEGORY.getResourceKey(category).orElseThrow();
                out.println("RCAT\t" + rcat + "\t" + key.identifier().toString());
                rcat++;
            }
        }
        System.out.println("DumpRecipeBook wrote " + outPath);
    }
}
