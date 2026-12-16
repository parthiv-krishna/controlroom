// The controlroom section of the system prompt (spec §9): how injection, auto-continue and
// questions work, so the agent uses the tools the way the runtime expects. Each fact is said once:
// what a tool does is in its description.

/** The section's XML tag in pi's system prompt. */
export const SECTION = 'controlroom';

/** The section text. */
export const PROMPT = `You run inside controlroom, which supervises this session for a user who is often away.
- Messages starting with "[controlroom]" come from controlroom (answers, notices), not from the user.
- Ask the user with ask_user, never with a blocking dialog. Keep working on what doesn't depend on the answer; end your turn only when you can't progress: the answer wakes you.
- Track multi-step work with todo. While pending or in-progress items remain, controlroom restarts you after each turn (auto-continue): mark items done as you finish them, block one (with the reason) when it needs the user, skip those that no longer apply. Don't end a turn just to report progress.`;
