CREATE TABLE IF NOT EXISTS desktop_history_revision (offset INTEGER NOT NULL);
INSERT INTO desktop_history_revision SELECT 0 WHERE NOT EXISTS (SELECT 1 FROM desktop_history_revision);

CREATE UNIQUE INDEX IF NOT EXISTS desktop_status_commands ON events(task,json_extract(detail,'$.command_id'))
    WHERE kind='desktop_status';
CREATE INDEX IF NOT EXISTS desktop_question_sequences ON events(task,json_extract(detail,'$.request'))
    WHERE kind='input_requested' AND json_valid(detail);
CREATE INDEX IF NOT EXISTS desktop_reply_sequences ON events(task,json_extract(detail,'$.change.Reply.request'))
    WHERE kind='input_replied' AND json_valid(detail);

-- Notifications and open inbox pages hold these cursors across restarts. SQLite would
-- otherwise recycle the newest rowid after the owner erases its conversation.
CREATE TABLE IF NOT EXISTS desktop_inbox_sequence (id INTEGER PRIMARY KEY, latest INTEGER NOT NULL);
INSERT OR IGNORE INTO desktop_inbox_sequence SELECT 1,COALESCE(MAX(rowid),0) FROM inbox_events;
CREATE TRIGGER IF NOT EXISTS desktop_inbox_cursor AFTER INSERT ON inbox_events
BEGIN
    UPDATE inbox_events SET rowid=(SELECT latest+1 FROM desktop_inbox_sequence WHERE id=1)
        WHERE rowid=NEW.rowid AND NEW.rowid<=(SELECT latest FROM desktop_inbox_sequence WHERE id=1);
    UPDATE desktop_inbox_sequence SET latest=MAX(latest+1,NEW.rowid) WHERE id=1;
END;

CREATE TABLE IF NOT EXISTS desktop_rooms (
    room TEXT NOT NULL, scoped INTEGER NOT NULL, pinned INTEGER NOT NULL DEFAULT 0,
    archived INTEGER NOT NULL DEFAULT 0, deleted INTEGER NOT NULL DEFAULT 0,
    cleanup INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(room,scoped));
-- Only opaque identities survive erasure, so commands can retry without restoring content.
CREATE TABLE IF NOT EXISTS desktop_erased_tasks (task TEXT PRIMARY KEY, room TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS desktop_folder_access (
    room TEXT PRIMARY KEY, revision TEXT NOT NULL UNIQUE, root TEXT NOT NULL, name TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS desktop_folder_command_access (revision TEXT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS desktop_folder_command_attempts (operation TEXT PRIMARY KEY);
CREATE TRIGGER IF NOT EXISTS desktop_clear_command_attempt AFTER DELETE ON actions
BEGIN DELETE FROM desktop_folder_command_attempts WHERE operation=OLD.operation; END;
CREATE TRIGGER IF NOT EXISTS desktop_clear_command_revision AFTER DELETE ON desktop_folder_access
BEGIN DELETE FROM desktop_folder_command_access WHERE revision=OLD.revision; END;
CREATE TRIGGER IF NOT EXISTS desktop_replace_command_revision AFTER UPDATE OF revision ON desktop_folder_access
BEGIN DELETE FROM desktop_folder_command_access WHERE revision=OLD.revision; END;
CREATE TRIGGER IF NOT EXISTS desktop_clear_folder_access AFTER UPDATE ON desktop_rooms
WHEN NEW.scoped=1 AND (NEW.deleted=1 OR NEW.archived=1)
BEGIN DELETE FROM desktop_folder_access WHERE room=NEW.room; END;
CREATE TABLE IF NOT EXISTS desktop_browser_access (
    room TEXT PRIMARY KEY, revision TEXT NOT NULL UNIQUE, endpoint TEXT NOT NULL, origin TEXT NOT NULL);
-- Existing revisions grant navigation only. A separate row opts this exact revision into forms.
CREATE TABLE IF NOT EXISTS desktop_browser_form_access (revision TEXT PRIMARY KEY);
-- Only opaque IDs are retained for attempts whose external response may be lost.
CREATE TABLE IF NOT EXISTS desktop_browser_form_attempts (operation TEXT PRIMARY KEY, draft TEXT NOT NULL UNIQUE);
CREATE TRIGGER IF NOT EXISTS desktop_clear_form_attempt AFTER DELETE ON actions
BEGIN DELETE FROM desktop_browser_form_attempts WHERE operation=OLD.operation; END;
CREATE TRIGGER IF NOT EXISTS desktop_clear_form_revision AFTER DELETE ON desktop_browser_access
BEGIN DELETE FROM desktop_browser_form_access WHERE revision=OLD.revision; END;
CREATE TRIGGER IF NOT EXISTS desktop_replace_form_revision AFTER UPDATE OF revision ON desktop_browser_access
BEGIN DELETE FROM desktop_browser_form_access WHERE revision=OLD.revision; END;
CREATE TRIGGER IF NOT EXISTS desktop_clear_browser_access AFTER UPDATE ON desktop_rooms
WHEN NEW.scoped=1 AND (NEW.deleted=1 OR NEW.archived=1)
BEGIN DELETE FROM desktop_browser_access WHERE room=NEW.room; END;
CREATE TABLE IF NOT EXISTS desktop_receipts_to_erase (operation TEXT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS desktop_erased_follow_ups (event_key TEXT PRIMARY KEY);

CREATE TRIGGER IF NOT EXISTS desktop_reject_erased_room BEFORE INSERT ON task_context
WHEN NEW.tenant='lunima-desktop' AND NEW.subject='workspace-owner' AND EXISTS (
    SELECT 1 FROM desktop_rooms WHERE scoped=1 AND room=NEW.conversation AND deleted=1)
BEGIN SELECT RAISE(ABORT,'这场对话已删除，请新建对话。'); END;

CREATE TRIGGER IF NOT EXISTS desktop_reject_erased_follow_up BEFORE INSERT ON follow_ups
WHEN EXISTS (SELECT 1 FROM desktop_erased_follow_ups WHERE event_key=NEW.event_key)
    OR (json_extract(NEW.event_key,'$[0]')='lunima-desktop'
        AND json_extract(NEW.event_key,'$[1]')='workspace-owner' AND EXISTS (
        SELECT 1 FROM desktop_rooms WHERE room=json_extract(NEW.event_key,'$[2]') AND scoped=1 AND deleted=1))
BEGIN SELECT RAISE(ABORT,'跟进所属对话已删除。'); END;
