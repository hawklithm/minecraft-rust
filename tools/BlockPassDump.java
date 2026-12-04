// Run with the pinned 26.3 server and dependency jars. Bootstrap redirects
// stdout through its logger; extract the PASS_BLOCK: suffixes, sort and write
// rust_client/src/native_default_pass_blocks.txt. Blocks overriding either
// handler are omitted even if some of their states might pass.
import net.minecraft.SharedConstants;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.state.BlockBehaviour;
import java.lang.reflect.Method;
public class BlockPassDump {
 public static void main(String[] args) throws Exception {
  SharedConstants.tryDetectVersion(); Bootstrap.bootStrap();
  for (Block b : BuiltInRegistries.BLOCK) {
   boolean overridden=false;
   for (Class<?> c=b.getClass(); c!=null && c!=BlockBehaviour.class; c=c.getSuperclass()) {
    for (Method m:c.getDeclaredMethods())
     if (m.getName().equals("useWithoutItem") || m.getName().equals("useItemOn")) overridden=true;
   }
   if (!overridden) System.out.println("PASS_BLOCK:"+BuiltInRegistries.BLOCK.getKey(b).getPath());
  }
 }
}
