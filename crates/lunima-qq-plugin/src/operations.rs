use crate::{MAX_TEXT_CHARS, QqError};
use reqwest::Method;
use serde::Serialize;
use serde_json::{Map, Value};

#[derive(Clone, Copy, Debug)]
pub(crate) enum ReceiptKind {
    Json,
    Optional,
    Message,
    Media,
    Upload,
}

pub(crate) struct PreparedRequest {
    pub method: Method,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub body: Option<Value>,
    pub receipt: ReceiptKind,
}

impl PreparedRequest {
    pub fn get(path: &str) -> Self {
        Self {
            method: Method::GET,
            path: path.into(),
            query: Vec::new(),
            body: None,
            receipt: ReceiptKind::Json,
        }
    }
}

/// A platform route with its permitted top-level arguments. QQ validates the
/// endpoint-specific schemas and platform entitlements. Hosts authorize the
/// complete proposed argument object before dispatch.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Operation {
    pub name: &'static str,
    pub summary: &'static str,
    pub method: &'static str,
    pub endpoint: &'static str,
    pub path_fields: &'static [&'static str],
    pub query_fields: &'static [&'static str],
    pub body_fields: &'static [&'static str],
    #[serde(skip)]
    receipt: ReceiptKind,
}

macro_rules! op {
    ($name:literal, $summary:literal, $method:literal, $url:literal, [$($path:literal),*], [$($query:literal),*], [$($body:literal),*], $receipt:ident) => {
        Operation { name: $name, summary: $summary, method: $method, endpoint: $url,
            path_fields: &[$($path),*], query_fields: &[$($query),*], body_fields: &[$($body),*], receipt: ReceiptKind::$receipt }
    };
}

const V2_MESSAGE: &[&str] = &[
    "msg_type",
    "content",
    "markdown",
    "keyboard",
    "msg_id",
    "event_id",
    "msg_seq",
    "media",
    "message_reference",
    "card",
];
const GUILD_MESSAGE: &[&str] = &[
    "content",
    "embed",
    "ark",
    "image",
    "msg_id",
    "event_id",
    "markdown",
    "keyboard",
    "message_reference",
];
const CHAT_UPLOAD: &[&str] = &[
    "file_type",
    "url",
    "srv_send_msg",
    "file_data",
    "file_name",
    "upload_id",
];

// Tencent's generated OpenAPI v2 references and the BotGo channel API source
// are the route authorities. Gateway discovery and credentials are host-only.
static OPERATIONS: &[Operation] = &[
    op!(
        "bot.me",
        "Read the current bot profile",
        "GET",
        "/users/@me",
        [],
        [],
        [],
        Json
    ),
    op!(
        "bot.share_link",
        "Generate a link to share this QQ bot",
        "POST",
        "/v2/generate_url_link",
        [],
        [],
        ["callback_data"],
        Json
    ),
    op!(
        "bot.guilds",
        "List the bot's QQ guilds (频道); this endpoint covers guilds only",
        "GET",
        "/users/@me/guilds",
        [],
        ["before", "after", "limit"],
        [],
        Json
    ),
    op!(
        "c2c.info",
        "Read a QQ user's basic profile",
        "GET",
        "/v2/users/{user_openid}/info",
        ["user_openid"],
        [],
        [],
        Json
    ),
    op!(
        "c2c.send",
        "Send or reply to a QQ direct message",
        "POST",
        "/v2/users/{user_openid}/messages",
        ["user_openid"],
        [],
        [
            "msg_type",
            "content",
            "markdown",
            "keyboard",
            "msg_id",
            "event_id",
            "msg_seq",
            "media",
            "message_reference",
            "card",
            "input_notify",
            "is_wakeup"
        ],
        Message
    ),
    op!(
        "c2c.recall",
        "Recall a bot message from a direct chat",
        "DELETE",
        "/v2/users/{user_openid}/messages/{message_id}",
        ["user_openid", "message_id"],
        [],
        [],
        Optional
    ),
    op!(
        "c2c.stream",
        "Send or update a QQ direct streaming message",
        "POST",
        "/v2/users/{user_openid}/stream_messages",
        ["user_openid"],
        [],
        [
            "input_mode",
            "input_state",
            "content_type",
            "content_raw",
            "event_id",
            "msg_id",
            "msg_seq",
            "index",
            "stream_msg_id",
            "is_wakeup"
        ],
        Message
    ),
    Operation {
        body_fields: CHAT_UPLOAD,
        ..op!(
            "c2c.upload",
            "Upload or complete rich media for a direct chat",
            "POST",
            "/v2/users/{user_openid}/files",
            ["user_openid"],
            [],
            [],
            Media
        )
    },
    op!(
        "c2c.upload_prepare",
        "Prepare a chunked direct-chat upload",
        "POST",
        "/v2/users/{user_openid}/upload_prepare",
        ["user_openid"],
        [],
        [
            "file_type",
            "file_name",
            "file_size",
            "md5",
            "sha1",
            "md5_10m"
        ],
        Upload
    ),
    op!(
        "c2c.upload_part_finish",
        "Confirm a direct-chat upload part",
        "POST",
        "/v2/users/{user_openid}/upload_part_finish",
        ["user_openid"],
        [],
        ["upload_id", "part_index", "block_size", "md5"],
        Optional
    ),
    Operation {
        body_fields: V2_MESSAGE,
        ..op!(
            "group.send",
            "Send or reply to a QQ group message",
            "POST",
            "/v2/groups/{group_openid}/messages",
            ["group_openid"],
            [],
            [],
            Message
        )
    },
    op!(
        "group.recall",
        "Recall a bot message from a group",
        "DELETE",
        "/v2/groups/{group_openid}/messages/{message_id}",
        ["group_openid", "message_id"],
        [],
        [],
        Optional
    ),
    Operation {
        body_fields: CHAT_UPLOAD,
        ..op!(
            "group.upload",
            "Upload or complete rich media for a group",
            "POST",
            "/v2/groups/{group_openid}/files",
            ["group_openid"],
            [],
            [],
            Media
        )
    },
    op!(
        "group.upload_prepare",
        "Prepare a chunked group upload",
        "POST",
        "/v2/groups/{group_openid}/upload_prepare",
        ["group_openid"],
        [],
        [
            "file_type",
            "file_name",
            "file_size",
            "md5",
            "sha1",
            "md5_10m"
        ],
        Upload
    ),
    op!(
        "group.upload_part_finish",
        "Confirm a group upload part",
        "POST",
        "/v2/groups/{group_openid}/upload_part_finish",
        ["group_openid"],
        [],
        ["upload_id", "part_index", "block_size", "md5"],
        Optional
    ),
    op!(
        "group.info",
        "Read QQ group details",
        "GET",
        "/v2/groups/{group_openid}/info",
        ["group_openid"],
        [],
        [],
        Json
    ),
    op!(
        "group.bot_state",
        "Read the bot's QQ group membership and delivery status",
        "GET",
        "/v2/groups/{group_openid}/bot_state",
        ["group_openid"],
        [],
        [],
        Json
    ),
    op!(
        "group.members",
        "List QQ group members (Tencent allowlisted apps only; not a message or mention history)",
        "GET",
        "/v2/groups/{group_openid}/members",
        ["group_openid"],
        ["cursor", "limit"],
        [],
        Json
    ),
    op!(
        "group.member",
        "Read one QQ group member",
        "GET",
        "/v2/groups/{group_openid}/members/{member_openid}",
        ["group_openid", "member_openid"],
        [],
        [],
        Json
    ),
    op!(
        "group.remove_members",
        "Remove selected QQ group members",
        "POST",
        "/v2/groups/{group_openid}/batch_remove_members",
        ["group_openid"],
        [],
        ["member_openids", "add_to_member_blacklist"],
        Json
    ),
    op!(
        "group.blacklist",
        "List QQ group blacklisted members",
        "GET",
        "/v2/groups/{group_openid}/member_blacklist",
        ["group_openid"],
        ["cursor", "limit"],
        [],
        Json
    ),
    op!(
        "group.update_blacklist",
        "Add or remove QQ group blacklist members",
        "POST",
        "/v2/groups/{group_openid}/member_blacklist",
        ["group_openid"],
        [],
        ["op", "member_openids"],
        Optional
    ),
    op!(
        "group.restrictions",
        "Read QQ group chat restrictions",
        "GET",
        "/v2/groups/{group_openid}/restrict_chat_setting",
        ["group_openid"],
        [],
        [],
        Json
    ),
    op!(
        "group.restrict_members",
        "Set or remove QQ group member chat restrictions",
        "POST",
        "/v2/groups/{group_openid}/restrict_chat_setting",
        ["group_openid"],
        [],
        ["members"],
        Optional
    ),
    op!(
        "group.join_requests",
        "List pending QQ group join requests",
        "GET",
        "/v2/groups/{group_openid}/join_request_list",
        ["group_openid"],
        ["cursor", "limit"],
        [],
        Json
    ),
    op!(
        "group.approve_join",
        "Approve or decline a QQ group join request",
        "POST",
        "/v2/groups/{group_openid}/approval_join_request/{member_openid}",
        ["group_openid", "member_openid"],
        [],
        [
            "op",
            "join_request_id",
            "reject_reason",
            "add_to_member_blacklist"
        ],
        Optional
    ),
    op!(
        "group.join_strategies",
        "List QQ group automatic join approval strategies",
        "GET",
        "/v2/groups/join_approval_strategy",
        [],
        ["cursor", "limit"],
        [],
        Json
    ),
    op!(
        "group.create_join_strategy",
        "Create a QQ group automatic join approval strategy",
        "POST",
        "/v2/groups/join_approval_strategy",
        [],
        [],
        [
            "group_openids",
            "group_ids",
            "is_enable",
            "expire_at",
            "remark"
        ],
        Json
    ),
    op!(
        "group.update_join_strategy",
        "Update a QQ group automatic join approval strategy",
        "PATCH",
        "/v2/groups/join_approval_strategy/{strategy_id}",
        ["strategy_id"],
        [],
        ["is_enable", "expire_at", "group_action", "remark"],
        Optional
    ),
    op!(
        "group.delete_join_strategy",
        "Delete a QQ group automatic join approval strategy",
        "DELETE",
        "/v2/groups/join_approval_strategy/{strategy_id}",
        ["strategy_id"],
        [],
        [],
        Optional
    ),
    op!(
        "group.execute_join_strategy",
        "Apply a QQ group automatic approval strategy to pending requests",
        "POST",
        "/v2/groups/join_approval_strategy/{strategy_id}/execute",
        ["strategy_id"],
        [],
        [],
        Optional
    ),
    op!(
        "group.update_join_whitelist",
        "Change a QQ group approval whitelist",
        "POST",
        "/v2/groups/join_approval_strategy/{strategy_id}/whitelist_users",
        ["strategy_id"],
        [],
        ["op", "whitelist_users"],
        Optional
    ),
    op!(
        "bot.menu",
        "Read the bot's global menu",
        "GET",
        "/v2/menu",
        [],
        [],
        [],
        Json
    ),
    op!(
        "bot.update_menu",
        "Replace the bot's global menu",
        "PUT",
        "/v2/menu",
        [],
        [],
        ["menu"],
        Json
    ),
    op!(
        "bot.panels",
        "List command panels for a QQ chat scope",
        "GET",
        "/v2/panels",
        [],
        ["scope", "cursor", "limit"],
        [],
        Json
    ),
    op!(
        "bot.create_panel",
        "Create a QQ command panel",
        "POST",
        "/v2/panels",
        [],
        [],
        [
            "scope",
            "target_type",
            "user_openids",
            "group_openids",
            "panel"
        ],
        Json
    ),
    op!(
        "bot.panel",
        "Read a QQ command panel",
        "GET",
        "/v2/panels/{panel_id}",
        ["panel_id"],
        [],
        [],
        Json
    ),
    op!(
        "bot.update_panel",
        "Update a QQ command panel",
        "PUT",
        "/v2/panels/{panel_id}",
        ["panel_id"],
        [],
        ["panel"],
        Optional
    ),
    op!(
        "bot.delete_panel",
        "Delete a QQ command panel",
        "DELETE",
        "/v2/panels/{panel_id}",
        ["panel_id"],
        [],
        [],
        Optional
    ),
    op!(
        "bot.update_panel_target",
        "Change the users or groups assigned to a QQ command panel",
        "PUT",
        "/v2/panels/{panel_id}/target",
        ["panel_id"],
        [],
        ["op", "user_openids", "group_openids"],
        Optional
    ),
    op!(
        "bot.media_images",
        "List image material for QQ Markdown messages",
        "GET",
        "/v2/media-images",
        [],
        ["cursor"],
        [],
        Json
    ),
    op!(
        "bot.delete_media_image",
        "Delete a QQ Markdown image material",
        "DELETE",
        "/v2/media-images/{image_id}/delete",
        ["image_id"],
        [],
        [],
        Optional
    ),
    op!(
        "interaction.ack",
        "Acknowledge a QQ button or configuration interaction",
        "PUT",
        "/interactions/{interaction_id}",
        ["interaction_id"],
        [],
        ["code", "data"],
        Optional
    ),
    op!(
        "guild.info",
        "Read QQ guild information",
        "GET",
        "/guilds/{guild_id}",
        ["guild_id"],
        [],
        [],
        Json
    ),
    op!(
        "guild.channels",
        "List a QQ guild's channels",
        "GET",
        "/guilds/{guild_id}/channels",
        ["guild_id"],
        [],
        [],
        Json
    ),
    op!(
        "channel.info",
        "Read a QQ channel",
        "GET",
        "/channels/{channel_id}",
        ["channel_id"],
        [],
        [],
        Json
    ),
    op!(
        "channel.create",
        "Create a QQ channel",
        "POST",
        "/guilds/{guild_id}/channels",
        ["guild_id"],
        [],
        [
            "name",
            "type",
            "sub_type",
            "position",
            "parent_id",
            "private_type",
            "private_user_ids",
            "speak_permission",
            "application_id"
        ],
        Json
    ),
    op!(
        "channel.update",
        "Update a QQ channel",
        "PATCH",
        "/channels/{channel_id}",
        ["channel_id"],
        [],
        [
            "name",
            "position",
            "parent_id",
            "private_type",
            "speak_permission"
        ],
        Json
    ),
    op!(
        "channel.delete",
        "Delete a QQ channel",
        "DELETE",
        "/channels/{channel_id}",
        ["channel_id"],
        [],
        [],
        Optional
    ),
    Operation {
        body_fields: GUILD_MESSAGE,
        ..op!(
            "channel.send",
            "Send or reply to a channel message",
            "POST",
            "/channels/{channel_id}/messages",
            ["channel_id"],
            [],
            [],
            Message
        )
    },
    op!(
        "channel.messages",
        "Read a page of QQ channel messages",
        "GET",
        "/channels/{channel_id}/messages",
        ["channel_id"],
        ["around", "before", "after", "limit"],
        [],
        Json
    ),
    op!(
        "channel.message",
        "Read one QQ channel message",
        "GET",
        "/channels/{channel_id}/messages/{message_id}",
        ["channel_id", "message_id"],
        [],
        [],
        Json
    ),
    Operation {
        body_fields: GUILD_MESSAGE,
        ..op!(
            "channel.edit_message",
            "Edit a QQ channel message",
            "PATCH",
            "/channels/{channel_id}/messages/{message_id}",
            ["channel_id", "message_id"],
            [],
            [],
            Message
        )
    },
    op!(
        "channel.recall",
        "Recall a QQ channel message",
        "DELETE",
        "/channels/{channel_id}/messages/{message_id}",
        ["channel_id", "message_id"],
        ["hidetip"],
        [],
        Optional
    ),
    op!(
        "channel.send_settings_guide",
        "Send a settings guide to a QQ channel",
        "POST",
        "/channels/{channel_id}/settingguide",
        ["channel_id"],
        [],
        ["content"],
        Message
    ),
    op!(
        "guild_dm.create",
        "Create a QQ guild direct conversation",
        "POST",
        "/users/@me/dms",
        [],
        [],
        ["recipient_id", "source_guild_id"],
        Json
    ),
    Operation {
        body_fields: GUILD_MESSAGE,
        ..op!(
            "guild_dm.send",
            "Send or reply to a QQ guild direct message",
            "POST",
            "/dms/{guild_id}/messages",
            ["guild_id"],
            [],
            [],
            Message
        )
    },
    op!(
        "guild_dm.recall",
        "Recall a QQ guild direct message",
        "DELETE",
        "/dms/{guild_id}/messages/{message_id}",
        ["guild_id", "message_id"],
        ["hidetip"],
        [],
        Optional
    ),
    op!(
        "guild_dm.send_settings_guide",
        "Send a settings guide to a QQ guild direct conversation",
        "POST",
        "/dms/{guild_id}/settingguide",
        ["guild_id"],
        [],
        ["setting_guide"],
        Message
    ),
    op!(
        "guild.members",
        "List a QQ guild's members",
        "GET",
        "/guilds/{guild_id}/members",
        ["guild_id"],
        ["after", "limit"],
        [],
        Json
    ),
    op!(
        "guild.member",
        "Read a QQ guild member",
        "GET",
        "/guilds/{guild_id}/members/{user_id}",
        ["guild_id", "user_id"],
        [],
        [],
        Json
    ),
    op!(
        "guild.remove_member",
        "Remove a QQ guild member",
        "DELETE",
        "/guilds/{guild_id}/members/{user_id}",
        ["guild_id", "user_id"],
        [],
        ["add_blacklist", "delete_history_msg_days"],
        Optional
    ),
    op!(
        "guild.roles",
        "List a QQ guild's roles",
        "GET",
        "/guilds/{guild_id}/roles",
        ["guild_id"],
        [],
        [],
        Json
    ),
    op!(
        "guild.create_role",
        "Create a QQ guild role",
        "POST",
        "/guilds/{guild_id}/roles",
        ["guild_id"],
        [],
        ["name", "color", "hoist"],
        Json
    ),
    op!(
        "guild.update_role",
        "Update a QQ guild role",
        "PATCH",
        "/guilds/{guild_id}/roles/{role_id}",
        ["guild_id", "role_id"],
        [],
        ["name", "color", "hoist"],
        Json
    ),
    op!(
        "guild.delete_role",
        "Delete a QQ guild role",
        "DELETE",
        "/guilds/{guild_id}/roles/{role_id}",
        ["guild_id", "role_id"],
        [],
        [],
        Optional
    ),
    op!(
        "guild.role_members",
        "List members with a QQ guild role",
        "GET",
        "/guilds/{guild_id}/roles/{role_id}/members",
        ["guild_id", "role_id"],
        ["start_index", "limit"],
        [],
        Json
    ),
    op!(
        "guild.assign_role",
        "Assign a QQ guild role to a member",
        "PUT",
        "/guilds/{guild_id}/members/{user_id}/roles/{role_id}",
        ["guild_id", "user_id", "role_id"],
        [],
        ["channel"],
        Optional
    ),
    op!(
        "guild.remove_role",
        "Remove a QQ guild role from a member",
        "DELETE",
        "/guilds/{guild_id}/members/{user_id}/roles/{role_id}",
        ["guild_id", "user_id", "role_id"],
        [],
        ["channel"],
        Optional
    ),
    op!(
        "guild.mute",
        "Set a QQ guild or selected members' mute setting",
        "PATCH",
        "/guilds/{guild_id}/mute",
        ["guild_id"],
        [],
        ["mute_end_timestamp", "mute_seconds", "user_ids"],
        Optional
    ),
    op!(
        "guild.mute_member",
        "Set a QQ guild member's mute setting",
        "PATCH",
        "/guilds/{guild_id}/members/{user_id}/mute",
        ["guild_id", "user_id"],
        [],
        ["mute_end_timestamp", "mute_seconds"],
        Optional
    ),
    op!(
        "guild.api_permissions",
        "Read QQ guild API permissions",
        "GET",
        "/guilds/{guild_id}/api_permission",
        ["guild_id"],
        [],
        [],
        Json
    ),
    op!(
        "guild.request_api_permission",
        "Ask a QQ guild administrator for an API permission",
        "POST",
        "/guilds/{guild_id}/api_permission/demand",
        ["guild_id"],
        [],
        ["channel_id", "api_identify", "desc"],
        Json
    ),
    op!(
        "guild.message_settings",
        "Read QQ guild proactive messaging settings",
        "GET",
        "/guilds/{guild_id}/message/setting",
        ["guild_id"],
        [],
        [],
        Json
    ),
    op!(
        "channel.member_permissions",
        "Read QQ channel permissions for a user",
        "GET",
        "/channels/{channel_id}/members/{user_id}/permissions",
        ["channel_id", "user_id"],
        [],
        [],
        Json
    ),
    op!(
        "channel.update_member_permissions",
        "Update QQ channel permissions for a user",
        "PUT",
        "/channels/{channel_id}/members/{user_id}/permissions",
        ["channel_id", "user_id"],
        [],
        ["add", "remove"],
        Optional
    ),
    op!(
        "channel.role_permissions",
        "Read QQ channel permissions for a role",
        "GET",
        "/channels/{channel_id}/roles/{role_id}/permissions",
        ["channel_id", "role_id"],
        [],
        [],
        Json
    ),
    op!(
        "channel.update_role_permissions",
        "Update QQ channel permissions for a role",
        "PUT",
        "/channels/{channel_id}/roles/{role_id}/permissions",
        ["channel_id", "role_id"],
        [],
        ["add", "remove"],
        Optional
    ),
    op!(
        "guild.announce",
        "Create a QQ guild announcement",
        "POST",
        "/guilds/{guild_id}/announces",
        ["guild_id"],
        [],
        [
            "channel_id",
            "message_id",
            "announces_type",
            "recommend_channels"
        ],
        Json
    ),
    op!(
        "guild.remove_announcement",
        "Remove a QQ guild announcement",
        "DELETE",
        "/guilds/{guild_id}/announces/{message_id}",
        ["guild_id", "message_id"],
        [],
        [],
        Optional
    ),
    op!(
        "channel.announce",
        "Create a QQ channel announcement",
        "POST",
        "/channels/{channel_id}/announces",
        ["channel_id"],
        [],
        ["message_id"],
        Json
    ),
    op!(
        "channel.remove_announcement",
        "Remove a QQ channel announcement",
        "DELETE",
        "/channels/{channel_id}/announces/{message_id}",
        ["channel_id", "message_id"],
        [],
        [],
        Optional
    ),
    op!(
        "channel.pins",
        "List QQ channel pinned messages",
        "GET",
        "/channels/{channel_id}/pins",
        ["channel_id"],
        [],
        [],
        Json
    ),
    op!(
        "channel.pin",
        "Pin a QQ channel message",
        "PUT",
        "/channels/{channel_id}/pins/{message_id}",
        ["channel_id", "message_id"],
        [],
        [],
        Json
    ),
    op!(
        "channel.unpin",
        "Unpin a QQ channel message",
        "DELETE",
        "/channels/{channel_id}/pins/{message_id}",
        ["channel_id", "message_id"],
        [],
        [],
        Optional
    ),
    op!(
        "channel.clear_pins",
        "Clear all pins in a QQ channel",
        "DELETE",
        "/channels/{channel_id}/pins/all",
        ["channel_id"],
        [],
        [],
        Optional
    ),
    op!(
        "channel.reaction_users",
        "List users of a QQ channel message reaction",
        "GET",
        "/channels/{channel_id}/messages/{message_id}/reactions/{emoji_type}/{emoji_id}",
        ["channel_id", "message_id", "emoji_type", "emoji_id"],
        ["cookie", "limit"],
        [],
        Json
    ),
    op!(
        "channel.add_reaction",
        "React to a QQ channel message",
        "PUT",
        "/channels/{channel_id}/messages/{message_id}/reactions/{emoji_type}/{emoji_id}",
        ["channel_id", "message_id", "emoji_type", "emoji_id"],
        [],
        [],
        Optional
    ),
    op!(
        "channel.remove_reaction",
        "Remove the bot's QQ channel message reaction",
        "DELETE",
        "/channels/{channel_id}/messages/{message_id}/reactions/{emoji_type}/{emoji_id}",
        ["channel_id", "message_id", "emoji_type", "emoji_id"],
        [],
        [],
        Optional
    ),
    op!(
        "channel.schedules",
        "List QQ channel schedules",
        "GET",
        "/channels/{channel_id}/schedules",
        ["channel_id"],
        ["since"],
        [],
        Json
    ),
    op!(
        "channel.schedule",
        "Read one QQ channel schedule",
        "GET",
        "/channels/{channel_id}/schedules/{schedule_id}",
        ["channel_id", "schedule_id"],
        [],
        [],
        Json
    ),
    op!(
        "channel.create_schedule",
        "Create a QQ channel schedule",
        "POST",
        "/channels/{channel_id}/schedules",
        ["channel_id"],
        [],
        ["schedule"],
        Json
    ),
    op!(
        "channel.update_schedule",
        "Update a QQ channel schedule",
        "PATCH",
        "/channels/{channel_id}/schedules/{schedule_id}",
        ["channel_id", "schedule_id"],
        [],
        ["schedule"],
        Json
    ),
    op!(
        "channel.delete_schedule",
        "Delete a QQ channel schedule",
        "DELETE",
        "/channels/{channel_id}/schedules/{schedule_id}",
        ["channel_id", "schedule_id"],
        [],
        [],
        Optional
    ),
    op!(
        "channel.voice_members",
        "List users in a QQ voice channel",
        "GET",
        "/channels/{channel_id}/voice/members",
        ["channel_id"],
        [],
        [],
        Json
    ),
    op!(
        "channel.audio",
        "Control audio playback in a QQ channel",
        "POST",
        "/channels/{channel_id}/audio",
        ["channel_id"],
        [],
        ["audio_url", "text", "status"],
        Json
    ),
    op!(
        "channel.mic_on",
        "Join a QQ channel microphone",
        "PUT",
        "/channels/{channel_id}/mic",
        ["channel_id"],
        [],
        [],
        Optional
    ),
    op!(
        "channel.mic_off",
        "Leave a QQ channel microphone",
        "DELETE",
        "/channels/{channel_id}/mic",
        ["channel_id"],
        [],
        [],
        Optional
    ),
];

pub fn operations() -> &'static [Operation] {
    OPERATIONS
}

pub fn operation(name: &str) -> Option<&'static Operation> {
    OPERATIONS.iter().find(|entry| entry.name == name)
}

impl Operation {
    pub fn is_write(&self) -> bool {
        self.method != "GET"
    }

    pub fn validate(&self, arguments: &Value) -> Result<(), QqError> {
        self.prepare(arguments.clone()).map(|_| ())
    }

    pub(crate) fn prepare(&self, arguments: Value) -> Result<PreparedRequest, QqError> {
        let Value::Object(mut arguments) = arguments else {
            return Err(QqError::InvalidInput(
                "QQ operation arguments must be an object",
            ));
        };
        let ids = object(arguments.remove("path"), self.path_fields)?;
        let query = object(arguments.remove("query"), self.query_fields)?;
        let body = object(arguments.remove("body"), self.body_fields)?;
        if !arguments.is_empty() {
            return Err(QqError::InvalidInput("Unknown QQ operation argument"));
        }
        let mut path = self.endpoint.to_owned();
        for field in self.path_fields {
            let value = ids
                .get(*field)
                .and_then(Value::as_str)
                .filter(|id| valid_path_id(id))
                .ok_or(QqError::InvalidInput(
                    "Missing or invalid QQ path identifier",
                ))?;
            path = path.replace(&format!("{{{field}}}"), value);
        }
        if self.name == "bot.panels" && !valid_scope(query.get("scope")) {
            return Err(QqError::InvalidInput("QQ panels require a valid scope"));
        }
        let query = query
            .into_iter()
            .map(|(key, value)| {
                let encoded = match value {
                    Value::String(value)
                        if value.len() <= 1_024 && !value.chars().any(char::is_control) =>
                    {
                        value
                    }
                    Value::Bool(value) => value.to_string(),
                    Value::Number(value) => value.to_string(),
                    _ => return Err(QqError::InvalidInput("Invalid QQ query parameter")),
                };
                Ok((key, encoded))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if !self.body_fields.is_empty()
            && body.is_empty()
            && !matches!(
                self.name,
                "bot.share_link"
                    | "guild.remove_member"
                    | "guild.assign_role"
                    | "guild.remove_role"
            )
        {
            return Err(QqError::InvalidInput(
                "QQ operation requires a request body",
            ));
        }
        let receipt = match self.name {
            "c2c.send" | "group.send" => validate_v2_message(self.name, &body)?,
            "channel.send" | "channel.edit_message" | "guild_dm.send" => {
                validate_reply(&body, false)?;
                if !["content", "embed", "ark", "image", "markdown"]
                    .iter()
                    .any(|key| body.contains_key(*key))
                {
                    return Err(QqError::InvalidInput(
                        "QQ channel message needs content or media",
                    ));
                }
                if let Some(url) = body.get("image") {
                    validate_https(url)?;
                }
                self.receipt
            }
            "c2c.upload" | "group.upload" => {
                let source_count = ["url", "file_data", "upload_id"]
                    .iter()
                    .filter(|key| body.contains_key(**key))
                    .count();
                if source_count != 1 {
                    return Err(QqError::InvalidInput(
                        "QQ rich media requires exactly one upload source",
                    ));
                }
                if let Some(url) = body.get("url") {
                    validate_https(url)?;
                }
                self.receipt
            }
            "c2c.stream" => {
                validate_reply(&body, true)?;
                self.receipt
            }
            "bot.create_panel" if !valid_scope(body.get("scope")) => {
                return Err(QqError::InvalidInput("QQ panels require a valid scope"));
            }
            _ => self.receipt,
        };
        let method =
            Method::from_bytes(self.method.as_bytes()).expect("static QQ operation method");
        let body = match self.name {
            "guild.create_role" | "guild.update_role" => {
                let filter = body
                    .keys()
                    .map(|field| (field.clone(), Value::from(1)))
                    .collect::<Map<_, _>>();
                Some(serde_json::json!({"guild_id":ids["guild_id"],"filter":filter,"update":body}))
            }
            _ if body.is_empty() && self.name != "bot.share_link" => None,
            _ => Some(Value::Object(body)),
        };
        if body
            .as_ref()
            .is_some_and(|value| value.to_string().len() > 32 * 1024 * 1024)
        {
            return Err(QqError::InvalidInput(
                "QQ request body exceeds the local upload limit",
            ));
        }
        Ok(PreparedRequest {
            method,
            path,
            query,
            body,
            receipt,
        })
    }
}

fn object(value: Option<Value>, allowed: &[&str]) -> Result<Map<String, Value>, QqError> {
    match value {
        None => Ok(Map::new()),
        Some(Value::Object(fields)) if fields.keys().all(|key| allowed.contains(&key.as_str())) => {
            Ok(fields)
        }
        _ => Err(QqError::InvalidInput(
            "Unknown or invalid QQ operation field",
        )),
    }
}

pub(crate) fn valid_path_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 512
        && id != "."
        && id != ".."
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-+=".contains(&byte))
}

fn valid_scope(value: Option<&Value>) -> bool {
    matches!(
        value.and_then(Value::as_str),
        Some("c2c" | "group" | "channel" | "dm")
    )
}

fn validate_https(value: &Value) -> Result<(), QqError> {
    if !value
        .as_str()
        .and_then(|value| url::Url::parse(value).ok())
        .is_some_and(|url| {
            url.scheme() == "https"
                && url.has_host()
                && url.username().is_empty()
                && url.password().is_none()
        })
    {
        return Err(QqError::InvalidInput(
            "QQ media URL must use HTTPS without credentials",
        ));
    }
    Ok(())
}

fn validate_reply(
    body: &Map<String, Value>,
    wakeup_can_reference_reply: bool,
) -> Result<(), QqError> {
    for key in ["msg_id", "event_id"] {
        if let Some(value) = body.get(key)
            && !value.as_str().is_some_and(|id| {
                !id.is_empty() && id.len() <= 512 && !id.chars().any(char::is_control)
            })
        {
            return Err(QqError::InvalidInput("Invalid QQ reply identifier"));
        }
    }
    if (body.contains_key("msg_id") && body.contains_key("event_id"))
        || (!wakeup_can_reference_reply
            && body.get("is_wakeup") == Some(&Value::Bool(true))
            && (body.contains_key("msg_id") || body.contains_key("event_id")))
    {
        return Err(QqError::InvalidInput(
            "QQ reply message, event, and wakeup references are mutually exclusive",
        ));
    }
    if let Some(seq) = body.get("msg_seq")
        && seq.as_u64().is_none_or(|value| value > 65_535)
    {
        return Err(QqError::InvalidInput("Invalid QQ message sequence"));
    }
    Ok(())
}

fn validate_v2_message(operation: &str, body: &Map<String, Value>) -> Result<ReceiptKind, QqError> {
    validate_reply(body, false)?;
    let kind = match body.get("msg_type") {
        None => Some(0),
        Some(kind) => kind.as_u64(),
    };
    let present = |key| body.get(key).is_some_and(Value::is_object);
    let content = body.get("content").and_then(Value::as_str);
    let valid = match kind {
        Some(0) => content
            .is_some_and(|text| !text.trim().is_empty() && text.chars().count() <= MAX_TEXT_CHARS),
        Some(2) => present("markdown") && content.is_none_or(str::is_empty),
        Some(6) => operation == "c2c.send" && present("input_notify"),
        Some(7) => body
            .get("media")
            .and_then(|media| media.get("file_info"))
            .and_then(Value::as_str)
            .is_some_and(|info| !info.is_empty()),
        Some(8) => present("card"),
        _ => false,
    };
    if !valid {
        return Err(QqError::InvalidInput("Invalid QQ message type or content"));
    }
    Ok(if kind == Some(6) {
        ReceiptKind::Optional
    } else {
        ReceiptKind::Message
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeSet;

    #[test]
    fn catalog_filters_endpoint_and_permission_relevant_arguments() {
        let names = operations()
            .iter()
            .map(|operation| operation.name)
            .collect::<BTreeSet<_>>();
        assert_eq!(names.len(), operations().len());
        assert!(
            operations()
                .iter()
                .all(|operation| operation.endpoint.starts_with('/')
                    && !operation.endpoint.starts_with("//"))
        );
        assert!(operation("https://example.invalid").is_none());
        let group = operation("group.send").unwrap();
        for path in ["../other", "%2F../x", "x?y", "..", "x\\y"] {
            assert!(
                group
                    .validate(&json!({"path":{"group_openid":path},"body":{"content":"abc"}}))
                    .is_err()
            );
        }
        assert!(group.validate(&json!({"path":{"group_openid":"group1"},"body":{"content":"abc","event_id":"event","msg_id":"message"}})).is_err());
        assert!(group.validate(&json!({"path":{"group_openid":"group1"},"body":{"msg_type":6,"input_notify":{"input_type":1}}})).is_err());
        let member = operation("group.member").unwrap();
        assert!(!member.is_write());
        assert!(
            member
                .validate(&json!({"path":{"group_openid":"group1","member_openid":"member1"}}))
                .is_ok()
        );
        let role = operation("guild.update_role")
            .unwrap()
            .prepare(json!({"path":{"guild_id":"g","role_id":"r"},"body":{"name":"New name"}}))
            .unwrap();
        assert_eq!(
            role.body.unwrap(),
            json!({"guild_id":"g","filter":{"name":1},"update":{"name":"New name"}})
        );
    }
}
