-- An ACP agent's working folder is no longer a setting: Antigravity starts in
-- an empty folder of its own, Claude Code in the first workspace root.
ALTER TABLE acp_runtimes DROP COLUMN default_cwd;
