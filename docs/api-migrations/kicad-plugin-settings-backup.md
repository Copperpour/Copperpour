### KiCad plugin settings backup (minor release)

Copperpour now keeps a backup of the KiCad plugin's `settings.json` in
`plugin-settings` inside your per-user Copperpour folder
(`%APPDATA%\copperpour\plugin-settings` on Windows). If a failed Windows KiCad update
deletes `settings.json`, starting another Copperpour version restores it and notes
this in the log and Settings.

The first update to this release is not protected because no backup exists yet. Close
your AI client and Copperpour Settings before updating. To reset the settings or
delete the backup, see [Settings backup](../KICAD_INTEGRATION.md#settings-backup).
