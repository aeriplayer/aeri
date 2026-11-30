# References

Projects aeri learns from. None of them is a specification: where one of their conventions is awkward, aeri takes the cleaner design and records the cost in an ADR ([ARCHITECTURE](ARCHITECTURE.md), pillar 8).

| Project | What aeri takes from it |
| --- | --- |
| [foobar2000](https://www.foobar2000.org/) | The starting point: playlists first, tags you can trust, and display and search that the user defines. Its field names and fallback table are the defaults ([SCRIPTING](SCRIPTING.md#coming-from-foobar2000)) |
| [fooyin](https://github.com/fooyin/fooyin) | The model for the whole: a playlist-centric player with a library, one script language, and a layout of widgets the user controls |
| [ruff](https://docs.astral.sh/ruff/) | The model for defaults: it works on first run and nothing it does is beyond the user's say |
| [Helix](https://helix-editor.com/) | The model for the stance: a second mover that recreates what vim got right and leaves its cruft behind, as aeri does with foobar2000 |
| [beets](https://beets.io/) | The style of the query syntax: bare words, `field:value`, `-` for negation |
