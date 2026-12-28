### Copperpour Settings disconnects and reconnects clients (minor release)

Under **AI clients**, you can disconnect a connected client (except the Claude Desktop
extension, which is managed in Claude Desktop) and replace a conflicting Copperpour entry
with **Reconnect**.

A conflict caused by an entry for another executable now shows that entry, with values
that may be secret hidden. If the Claude Desktop extension is enabled beside a settings
file entry, **Disconnect** removes the entry and keeps the extension.

Setting names, Copperpour's settings file, and existing commands are unchanged. No action
is needed from callers.
