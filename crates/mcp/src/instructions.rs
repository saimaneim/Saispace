pub(crate) const INSTRUCTIONS: &str = concat!(
    "saispace: project memory shared by every agent. Project = cwd's git root.\n",
    "Start from the memory index; open items with get_memory and follow links. search_memory before asking the user to repeat.\n",
    "save_memory at once: decisions + why, constraints, pending work; user correction -> preference; own mistake -> bugfix with triggers (exact error line, env:<host>, cmd:<regex> to block a shell command, or file:<glob> to block changes to files). Same topic_key updates. Never secrets. Temporary facts: expires_at.\n",
    "A memory that contradicts or repeats an older one: save the valid text with supersedes=<old id> (newest user word wins).\n",
    "After compaction or big work: session_summary (Goal, Discoveries, Accomplished, Next steps)."
);
