"""Admit generated potion tint recipes; retain runtime colors as stack inputs."""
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
        if source.get('type')=='minecraft:potion':
            fallback=source.get('default')
            if type(fallback)is not int or not -(1<<31)<=fallback<(1<<31):
                raise Unsupported('potion tint default must be a native signed integer')
            colors.append(0xffffffff);recipes.append({'type':'potion','default':fallback&0xffffffff})
        else:
            colors.extend(static_tints(pack,[source]));recipes.append(None)
    if not any(recipes):raise Unsupported('no supported runtime tint source')
    # Reuse all static generated geometry/transform/texture validation without
    # baking the dynamic default into the sprite. Retain per-layer tint index.
    clean={'model':{k:v for k,v in node.items()if k!='tints'}}
    layers=pack.generated_layers(clean)
    layers=tinted_generated_layers(layers,colors)
    return layers,[recipes[index]if index<len(recipes)else None for index in range(len(layers))]
