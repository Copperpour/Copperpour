### Copperpour Settings has a new layout and new labels (minor release)

Copperpour Settings replaces **End settings session** with a footer button labeled
**Close** (or **Cancel** while there are unsaved changes). **AI client setup** is now
**AI clients** and shows the clients that have Copperpour; **Connect a client** lists the
others. **Install Copperpour MCP** is now **Connect**, and **Update guidance** is now
**Update skills**.

When a newer release exists, Settings and `copperpour status --check-update` give
numbered steps for this installation instead of one paragraph. For the KiCad plugin,
these steps and `restart_guidance` in `get_installation_info` now say to close the AI
client and Copperpour Settings before the update.

Setting names, Copperpour's settings file, and existing commands are unchanged. No action
is needed from callers.
