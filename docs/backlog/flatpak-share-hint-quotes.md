---
worth: maybe
where: src/agents/server/save_attachment.rs (share_hint)
added: 2026-12-08
---
# The Flatpak share hint puts the typed folder in double quotes

`share_hint` gives `flatpak override --user --filesystem="{folder}" {app_id}` with the folder that the agent
typed. Double quotes do not stop `$(...)`, backticks or a `"` in the name. If an agent types such a folder and the
user copies the command into a terminal, the shell runs that part.

The hint goes only to the agent, in the error of the tool. An agent that can type such a folder can also give
the user a dangerous command directly, so the quotes do not add much protection. But a correct command is
better: use single quotes and change each `'` to `'\''`, or do not give a command for a folder with characters
that the shell uses. Update `the_flatpak_says_how_to_share_a_folder`.
