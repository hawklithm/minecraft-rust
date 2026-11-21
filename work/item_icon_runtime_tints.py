"""Admit direct generated runtime tint recipes; retain stack colors as inputs."""
from item_icon_errors import Unsupported
from item_icon_tints import static_tints,tinted_generated_layers

def generated_runtime_layers(pack,definition):
    node=definition.get('model',{})
    if definition.get('oversized_in_gui',False) or node.get('type')!='minecraft:model':
        raise Unsupported('runtime tint requires a direct standard GUI model')
    sources=node.get('tints',[])
    if not isinstance(sources,list)or not 1<=len(sources)<=64:
        raise Unsupported('runtime tint sources missing or out of bound')
    colors=[];recipes=[]
    for source in sources:
        if not isinstance(source,dict):raise Unsupported('runtime tint source must be an object')
        kind=source.get('type')
        if kind in ('minecraft:potion','minecraft:dye','minecraft:firework'):
            fallback=source.get('default')
            if type(fallback)is not int or not -(1<<31)<=fallback<(1<<31):
                raise Unsupported('runtime tint default must be a native signed integer')
            colors.append(0xffffffff);recipes.append({'type':kind.split(':',1)[1],'default':fallback&0xffffffff})
        elif kind=='minecraft:constant':
            colors.extend(static_tints(pack,[source]));recipes.append(None)
        else:raise Unsupported('unsupported runtime tint source '+str(kind))
    if not any(recipes):raise Unsupported('no supported runtime tint source')
    # Reuse all static generated geometry/transform/texture validation without
    # baking the dynamic default into the sprite. Retain per-layer tint index.
    clean={'model':{k:v for k,v in node.items()if k!='tints'}}
    layers=pack.generated_layers(clean)
    layers=tinted_generated_layers(layers,colors)
    return layers,[recipes[index]if index<len(recipes)else None for index in range(len(layers))]


def dyed_conditional_generated_layers(pack, definition):
    """Admit the native wolf-armor ``has_component(dyed_color)`` split only.

    The two branches remain distinct recipes: rendering the dyable branch for a
    stack that has no effective dyed-color component is not a visual fallback.
    Keep this deliberately narrow until other conditional properties have their
    own stack/context contracts.
    """
    node = definition.get("model", {})
    if (definition.get("oversized_in_gui", False) or not isinstance(node, dict)
            or set(node) - {"type", "property", "component", "on_true", "on_false"}
            or node.get("type") != "minecraft:condition"
            or node.get("property") != "minecraft:has_component"
            or node.get("component") != "minecraft:dyed_color"):
        raise Unsupported("runtime dye condition requires the exact wolf-armor component split")
    true_node, false_node = node.get("on_true"), node.get("on_false")
    if not isinstance(true_node, dict) or not isinstance(false_node, dict):
        raise Unsupported("runtime dye condition branches must be objects")
    base_status, base_layers = pack.static_layers({"model": false_node})
    if base_status != "GENERATED_STATIC":
        raise Unsupported("runtime dye condition false branch is not generated")
    dyed_layers, dyed_tints = generated_runtime_layers(pack, {"model": true_node})
    return [(47, dyed_layers, dyed_tints), (None, base_layers, [])]


def broken_conditional_generated_layers(pack, definition):
    """Admit the direct generated `broken` split used by the 26.3 elytra."""
    node = definition.get("model", {})
    if (definition.get("oversized_in_gui", False) or not isinstance(node, dict)
            or set(node) - {"type", "property", "on_true", "on_false"}
            or node.get("type") != "minecraft:condition"
            or node.get("property") != "minecraft:broken"):
        raise Unsupported("runtime broken condition requires the exact elytra split")
    true_node, false_node = node.get("on_true"), node.get("on_false")
    if not isinstance(true_node, dict) or not isinstance(false_node, dict):
        raise Unsupported("runtime broken condition branches must be objects")
    true_status, true_layers = pack.static_layers({"model": true_node})
    false_status, false_layers = pack.static_layers({"model": false_node})
    if true_status != "GENERATED_STATIC" or false_status != "GENERATED_STATIC":
        raise Unsupported("runtime broken condition branches are not generated")
    return [(True, true_layers), (None, false_layers)]
