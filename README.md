# pcbcraft-kicad-bridge

Lets another program work on the board or the schematic that is open in a running [KiCad](https://www.kicad.org/). The program writes one request per line to the standard input of the bridge, and reads one answer per line from its standard output. Both are JSON.

The bridge does the part that is particular to KiCad's API: protobuf messages in envelopes, the framing of NNG on a Unix socket, waiting while KiCad is busy, commits, and moving a footprint together with everything in it.

[pcbcraft](https://github.com/railcraft-tech/pcbcraft) uses it, and any other program can too. It needs no pcbcraft.

- KiCad 10 and 11, with **Preferences > Plugins > Enable KiCad API** switched on. Reading a schematic again needs KiCad 11.
- Linux (x86-64 and ARM64) and macOS (Apple silicon).
- It never opens a file of KiCad and never uses the network.

## Install

pcbcraft brings the bridge along, or downloads it when it is missing. There is nothing to do.

By hand, take the archive for your system from the [releases](https://github.com/railcraft-tech/pcbcraft-kicad-bridge/releases) and put the program into a directory of your `PATH`:

```sh
tar -xzf pcbcraft-kicad-bridge-x86_64-unknown-linux-gnu.tar.gz pcbcraft-kicad-bridge
install -D -m 755 pcbcraft-kicad-bridge ~/.local/bin/pcbcraft-kicad-bridge
```

Or build it. Only Rust is needed, no `protoc`:

```sh
cargo build --release
```

## Try it

KiCad listens on `/tmp/kicad/api.sock`, and a second KiCad on `/tmp/kicad/api-<pid>.sock`.

```sh
echo '{"do":"running","kicads":{"sockets":["/tmp/kicad/api.sock"]}}' | pcbcraft-kicad-bridge
```

```text
{"ok":[{"documents":[{"kind":"board","path":"/work/radio.kicad_pcb"}],"problem":null,"socket":"/tmp/kicad/api.sock","version":"10.0.9"}]}
```

## Requests

Each answer is `{"ok": …}` with the result, or `{"error": "why"}`. An error does not end the bridge. It ends when its standard input does.

Lengths are in nanometres and angles in degrees, as in KiCad. `y` points down.

### Finding KiCad

`kicads` says where to look. `token` is for a program that KiCad started itself: the value of `KICAD_API_TOKEN`. It belongs to the first socket and can be left out.

| Request | Answer |
|---|---|
| `version` | The version of the bridge |
| `running` | Every KiCad that listens: `socket`, `version`, `documents`, and in `problem` why it did not answer |
| `open_board` | `true`. The next requests are about this board. An error when no KiCad has it open |
| `open_schematic` | Whether a KiCad 11 has the schematic with this main sheet open. The next requests are about it |
| `cli` | The path of the `kicad-cli` that belongs to the KiCad of the open document, or `null` |

```jsonl
{"do":"version"}
{"do":"running","kicads":{"sockets":["/tmp/kicad/api.sock"],"token":""}}
{"do":"open_board","kicads":{"sockets":["/tmp/kicad/api.sock"]},"path":"/work/radio.kicad_pcb"}
{"do":"open_schematic","kicads":{"sockets":["/tmp/kicad/api.sock"]},"path":"/work/radio.kicad_sch"}
{"do":"cli"}
```

Paths are absolute and have their links resolved.

### On an open board

| Request | Answer |
|---|---|
| `text` | The whole board in the format of its file, with the edits that are not saved |
| `nets` | The names of all nets |
| `copper` | Every straight track and every through via |
| `parts` | Every footprint: `id`, `reference`, `locked`, and `back` when it is on the back |
| `originals` | The items with these ids as they are now. Unknown ids are left out. `data` is only for the bridge |
| `altered` | The ids of those originals that are not on the board as they were |
| `change` | `null`. Makes all edits as one undo step called `name`, or none of them |
| `undo` | `null`. Undoes the last step, whoever made it |
| `refill_zones` | `null`, when all zones are filled |
| `save` | `null`. KiCad does not say when saving fails, so compare the file afterwards |

```jsonl
{"do":"text"}
{"do":"nets"}
{"do":"copper"}
{"do":"parts"}
{"do":"originals","ids":["5c4f2ae5-0f5f-4c5e-8d1b-3f1f0f6f0a11"]}
{"do":"altered","originals":[{"id":"5c4f2ae5-0f5f-4c5e-8d1b-3f1f0f6f0a11","data":"…"}]}
{"do":"undo"}
{"do":"refill_zones"}
{"do":"save"}
```

The edits of `change` are `add`, `delete`, `move`, `restore`, and since 0.2.0 `print` and `restyle`. New items bring their own id, a UUID. `free` is about a via: it keeps its net whatever it touches. `restore` takes what `originals` answered.

```jsonl
{"do":"change","name":"Route GND","edits":[{"add":{"free":false,"copper":{"id":"0b0e7a52-6f0e-4d0c-9a53-6f4f6a1f2c01","net":"GND","form":{"track":{"layer":"F.Cu","width":250000,"ends":[[10000000,10000000],[12500000,10000000]]}}}}}]}
{"do":"change","name":"Stitch GND","edits":[{"add":{"free":true,"copper":{"id":"0b0e7a52-6f0e-4d0c-9a53-6f4f6a1f2c02","net":"GND","form":{"via":{"at":[12500000,10000000],"diameter":600000,"drill":300000}}}}}]}
{"do":"change","name":"Move R1","edits":[{"move":{"id":"5c4f2ae5-0f5f-4c5e-8d1b-3f1f0f6f0a11","at":[20000000,15000000],"rotation":90.0,"flip":false}}]}
{"do":"change","name":"Take back","edits":[{"delete":"0b0e7a52-6f0e-4d0c-9a53-6f4f6a1f2c01"},{"restore":{"id":"5c4f2ae5-0f5f-4c5e-8d1b-3f1f0f6f0a11","data":"…"}}]}
```

`print` adds a text or one straight line on a layer that is no copper. `align` is `left`, `center`, or `right`, `mirrored` is for a text on the back, and without `stroke` KiCad works out how thick the letters are.

`restyle` changes how a text looks, also one of a footprint. Besides `id` it takes `at`, `rotation`, `height`, `stroke`, and `hidden`, and what is left out stays as it is. When its footprint moves in the same change, `at` and `rotation` are meant as before that. KiCad hides only the fields of a footprint.

```jsonl
{"do":"change","name":"Label J1","edits":[{"print":{"id":"0b0e7a52-6f0e-4d0c-9a53-6f4f6a1f2c03","layer":"F.SilkS","form":{"text":{"words":"USB","at":[12500000,9000000],"rotation":0.0,"height":1000000,"width":1000000,"stroke":150000,"align":"center","mirrored":false}}}}]}
{"do":"change","name":"Underline J1","edits":[{"print":{"id":"0b0e7a52-6f0e-4d0c-9a53-6f4f6a1f2c04","layer":"F.SilkS","form":{"line":{"width":120000,"ends":[[11000000,10000000],[14000000,10000000]]}}}}]}
{"do":"change","name":"Name of R1","edits":[{"restyle":{"id":"7d1c2a90-2b1d-4a0c-8c55-1d3f0a9e7b21","at":[20000000,13500000],"height":800000,"hidden":false}}]}
```

### On an open schematic

For a program that writes the sheets itself and wants KiCad to show the result.

| Request | Answer |
|---|---|
| `problem` | Why the sheets must not be written now, for example because of edits that are not saved, or `null` |
| `reload` | `null`. KiCad reads the sheets again and shows one of the changed pages |

`path` has the ids of the sheets that lead to a page.

```jsonl
{"do":"problem"}
{"do":"reload","changed":[{"path":"/6d3f7e0e-13b3-4a44-8b0a-1f2d8f0a3c10","items":["9a7c1b1e-55f0-4c39-9a3c-3c6f1c2f7b21"]}]}
```

## Development

```sh
cargo fmt --check
cargo test
```

The tests talk to a KiCad that they play themselves. To try a new build with pcbcraft, set `PCBCRAFT_KICAD_BRIDGE` to the path of the program.

To release, raise `version` in `Cargo.toml` and push the tag `v<version>`. GitHub Actions builds the archives and publishes them with `SHA256SUMS`. pcbcraft names one version of the bridge and its checksums, so it takes a new release only after a change there.

## License

[GPL-3.0-or-later](LICENSE), because the messages in `proto/` are copies from KiCad, which has this license.

This project is not affiliated with KiCad.
