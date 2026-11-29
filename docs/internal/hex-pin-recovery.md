# Hex pin policy recovery

After a journal write error, close the session. Start a new session to read the
journal under its file lock. On Unix, the rename can publish the new journal
before the directory sync fails, so the previous in-memory state may be stale.

An Apply Intent without a saved success receipt leaves ownership uncertain.
Keep the journal and its saved prior value for recovery. Leave the policy
untouched while ownership is uncertain, even if the current value is DWORD 1.

The journal lock serializes Sidenote's journal sessions. The Windows backend's
policy comparison is best effort against other registry writers. The comparison
and the set or delete are separate calls. Another writer's edit between them can
be overwritten or deleted during apply or restore.
