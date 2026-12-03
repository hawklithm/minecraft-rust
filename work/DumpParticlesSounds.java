import java.io.FileWriter;
import java.io.PrintWriter;

import net.minecraft.SharedConstants;
import net.minecraft.core.particles.ParticleType;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.resources.Identifier;
import net.minecraft.server.Bootstrap;
import net.minecraft.sounds.SoundEvent;
import net.minecraft.world.level.block.Block;

/**
 * E109: dump the registry ids the four world-feedback packets need on the wire.
 *
 * Rows:
 * <pre>
 * PARTICLE   {@code <name>} \t {@code <registry id>}        (CB 48 particle dispatch key)
 * SOUND      {@code <name>} \t {@code <registry id>}        (CB 119/118/36 holder id)
 * BLOCKSOUND {@code <block>} \t {@code <breakSound key>} \t {@code <volume>} \t {@code <pitch>}
 * </pre>
 *
 * BLOCKSOUND mirrors `SoundType.getBreakSound/getVolume/getPitch`, which is what
 * `ServerPlayerGameMode.destroyBlock` plays as CB 119 after `levelEvent(2001)`.
 */
public final class DumpParticlesSounds {
    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();

        String outPath = args.length > 0 ? args[0] : "particles_sounds.tsv";
        try (PrintWriter out = new PrintWriter(new FileWriter(outPath))) {
            for (ParticleType<?> p : BuiltInRegistries.PARTICLE_TYPE) {
                out.println("PARTICLE\t" + BuiltInRegistries.PARTICLE_TYPE.getKey(p) + "\t"
                        + BuiltInRegistries.PARTICLE_TYPE.getId(p));
            }
            for (SoundEvent s : BuiltInRegistries.SOUND_EVENT) {
                Identifier key = BuiltInRegistries.SOUND_EVENT.getKey(s);
                out.println("SOUND\t" + key + "\t" + BuiltInRegistries.SOUND_EVENT.getId(s));
            }
            int blocks = 0;
            for (Block block : BuiltInRegistries.BLOCK) {
                String name = BuiltInRegistries.BLOCK.getKey(block).toString();
                var st = block.defaultBlockState().getSoundType();
                SoundEvent brk = st.getBreakSound();
                SoundEvent place = st.getPlaceSound();
                float volume = st.getVolume();
                float pitch = st.getPitch();
                out.println("BLOCKSOUND\t" + name + "\t" + BuiltInRegistries.SOUND_EVENT.getKey(brk)
                        + "\t" + volume + "\t" + pitch);
                out.println("PLACE\t" + name + "\t" + BuiltInRegistries.SOUND_EVENT.getKey(place)
                        + "\t" + volume + "\t" + pitch);
                blocks++;
            }
            System.out.println("particles=" + BuiltInRegistries.PARTICLE_TYPE.size()
                    + " sounds=" + BuiltInRegistries.SOUND_EVENT.size()
                    + " blocks=" + blocks);
        }
    }
}
