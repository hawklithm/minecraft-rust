//! E143：`show_dialog`（CB 143）/ `Dialog` 编码。
//!
//! 反编译依据（`work/jadx-out/sources/net/minecraft/`，26.3）：
//!  - `ClientboundShowDialogPacket`：`Dialog.STREAM_CODEC` =
//!    `ByteBufCodecs.holder(Registries.DIALOG, fromCodecWithRegistriesTrusted(DIRECT_CODEC))`
//!    → `[varint holderId]`（0 = 内联值）+ 网络 NBT（`FriendlyByteBuf.writeNbt`，
//!    即 `NbtIo.writeAnyTag`：type byte + 根名 + payload）；
//!  - `Dialog.DIRECT_CODEC` = `DIALOG_TYPE.byNameCodec().dispatch(Dialog::codec)`
//!    → NBT compound 里的 `"type"` 字段是注册名（notice / server_links /
//!    dialog_list / multi_action / confirmation）；
//!  - `NoticeDialog.MAP_CODEC` = `CommonDialogData.MAP_CODEC` +
//!    `action`（optional，默认 `DEFAULT_ACTION` = GUI_OK）；
//!  - `CommonDialogData`：`title`（Component）、`external_title`（可选）、
//!    `can_close_with_escape`（默认 true）、`pause`（默认 true）、
//!    `after_action`（默认 `"close"`）、`body`（默认空）、`inputs`（默认空）；
//!    校验要求 pause=true 时 `after_action` 必须是 close/wait_for_response；
//!  - `ComponentSerialization.CODEC` 接受裸字符串（`Codec.either(STRING, …)`），
//!    所以最小 dialog 只需 `{type:"minecraft:notice", title:"…"}`。
//!
//! 边界：只编码 `notice` 类型、正文/输入/按钮动作留默认；不实现
//! `/dialog show` 的注册表 id 引用（只发内联值）。

use crate::nbt::{self, Compound};

/// `NoticeDialog` 的最小 NBT 表示（其余字段全部走 MAP_CODEC 的默认值）。
pub fn notice_dialog(title: &str) -> Compound {
    let mut c = Compound::new();
    c.put_string("type", "minecraft:notice");
    c.put_string("title", title);
    c
}

/// `ClientboundShowDialogPacket`：`[varint 0 = Holder.direct][named NBT]`。
pub fn encode_show_dialog(title: &str) -> Vec<u8> {
    let mut out = Vec::new();
    crate::protocol::write_varint(&mut out, 0);
    out.extend_from_slice(&nbt::to_bytes(&notice_dialog(title), ""));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn show_dialog_is_direct_holder_plus_nbt_compound() {
        let payload = encode_show_dialog("Hello world");
        assert_eq!(payload[0], 0, "Holder.direct");
        assert_eq!(payload[1], 10, "root tag = compound");
        assert_eq!(&payload[2..4], &[0, 0], "empty root name");
        assert_eq!(*payload.last().unwrap(), 0, "compound end");
    }

    #[test]
    fn dialog_nbt_round_trips_through_the_nbt_reader() {
        let payload = encode_show_dialog("E143 dialog");
        let (name, compound) = nbt::from_bytes(&payload[1..]).expect("nbt");
        assert_eq!(name, "");
        assert_eq!(compound.get_string("type"), Some("minecraft:notice"));
        assert_eq!(compound.get_string("title"), Some("E143 dialog"));
        // 其余字段使用 CommonDialogData 的默认值，不写进 NBT。
        assert_eq!(compound.len(), 2);
    }

    #[test]
    fn notice_compound_has_the_dispatch_type_field() {
        let c = notice_dialog("t");
        assert_eq!(c.get_string("type"), Some("minecraft:notice"));
        assert_eq!(c.get_string("title"), Some("t"));
    }
}
