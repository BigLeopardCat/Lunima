INSERT OR IGNORE INTO desktop_receipts_to_erase SELECT operation FROM actions WHERE task IN erasing;
INSERT OR IGNORE INTO desktop_erased_follow_ups SELECT key FROM erasing_events;
DELETE FROM background_checks WHERE task IN erasing OR event_key IN erasing_events;
DELETE FROM interest_checks WHERE event_key IN erasing_events;
DELETE FROM published_findings WHERE task IN erasing;
DELETE FROM follow_ups WHERE event_key IN erasing_events;

-- A private memory and its command IDs belong to this room. Subject memory
-- keeps its provenance even when the source conversation is removed.
DELETE FROM memory_receipts WHERE json_extract(entry,'$[0]')='conversation_memory'
    AND (json_extract(entry,'$[1].tenant'),json_extract(entry,'$[1].subject'),
         json_extract(entry,'$[1].conversation'),json_extract(entry,'$[1].agent'),
         json_extract(entry,'$[2]'),json_extract(entry,'$[3]'))
    IN (SELECT tenant,subject,source_conversation,agent,topic,name FROM conversation_memories
        WHERE source_task IN erasing);
DELETE FROM conversation_memories WHERE source_task IN erasing;

-- A collaboration reply or a delivery accepted in another conversation belongs to its
-- recipient as well. Release those copies when both endpoints have been erased.
-- Revisit only this room and the few remaining provenance rows. Previously erased IDs
-- with no surviving references need no further work.
CREATE TEMP TABLE IF NOT EXISTS retiring (task TEXT PRIMARY KEY);
DELETE FROM retiring;
INSERT INTO retiring SELECT task FROM erasing;
INSERT OR IGNORE INTO retiring SELECT c.task FROM task_context c
    WHERE c.tenant='lunima-desktop.external.erased' AND c.subject='history'
    AND EXISTS (SELECT 1 FROM desktop_erased_tasks e WHERE e.task=c.task);
DELETE FROM agent_requests WHERE parent IN retiring AND child IN retiring;
DELETE FROM conversation_messages WHERE source_task IN retiring AND turn IN retiring;
DELETE FROM deliveries WHERE task IN retiring AND (executor IS NULL OR executor IN retiring);

DELETE FROM inbox_events WHERE task IN erasing;
DELETE FROM events WHERE task IN erasing;
DELETE FROM checkpoints WHERE task IN erasing;
DELETE FROM controls WHERE task IN erasing;
DELETE FROM input_requests WHERE task IN erasing;
DELETE FROM task_timers WHERE task IN erasing;
DELETE FROM tool_feedback WHERE task IN erasing;
DELETE FROM task_limits WHERE task IN erasing;
DELETE FROM first_model_calls WHERE task IN erasing;
DELETE FROM action_approvals WHERE task IN erasing;
DELETE FROM delivery_requirements WHERE task IN erasing;
DELETE FROM urgent_tasks WHERE task IN erasing;
DELETE FROM task_progress WHERE task IN erasing;
DELETE FROM task_plans WHERE task IN erasing;
DELETE FROM task_steering WHERE task IN erasing;
DELETE FROM receipt_reviews WHERE operation IN (SELECT operation FROM actions WHERE task IN erasing);
DELETE FROM overlap_actions WHERE operation IN (SELECT operation FROM actions WHERE task IN erasing);
DELETE FROM steering_barriers WHERE task IN erasing OR operation IN (SELECT operation FROM actions WHERE task IN erasing);
DELETE FROM actions WHERE task IN retiring
    AND NOT EXISTS (SELECT 1 FROM deliveries WHERE id=actions.operation);

CREATE TEMP TABLE IF NOT EXISTS kept_erased (task TEXT PRIMARY KEY);
DELETE FROM kept_erased;
INSERT INTO kept_erased SELECT task FROM retiring
    WHERE task IN (SELECT source_task FROM agent_memories
               UNION SELECT parent FROM agent_requests UNION SELECT child FROM agent_requests
               UNION SELECT task FROM deliveries UNION SELECT executor FROM deliveries
               UNION SELECT source_task FROM conversation_messages UNION SELECT turn FROM conversation_messages);
-- Core foreign keys preserve the provenance of explicitly saved memory and shared receipts.
-- Retained rows leave all user-visible contexts and lose their original submit command.
UPDATE tasks SET command='erased/'||id, submission='', goal='', grants='[]', observations='[]',
    problem=NULL, artifact=CASE WHEN EXISTS (
        SELECT 1 FROM agent_requests WHERE child=tasks.id
        AND parent NOT IN retiring) THEN artifact END
    WHERE id IN kept_erased;
INSERT INTO task_context(task,tenant,subject,conversation,agent)
    SELECT e.task,'lunima-desktop.external.erased','history',e.room,'Lunima'
    FROM desktop_erased_tasks e WHERE e.task IN kept_erased
    ON CONFLICT(task) DO UPDATE SET tenant=excluded.tenant, subject=excluded.subject;
DELETE FROM task_context WHERE task IN retiring AND task NOT IN kept_erased;
DELETE FROM tasks WHERE id IN retiring AND id NOT IN kept_erased;
