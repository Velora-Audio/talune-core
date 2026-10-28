# CLI spec — `talune`

Última atualização: 2026-10-25. Código: `crates/talune-cli/src/main.rs`.

Binário: `talune` (crate `talune-cli`). Todos os comandos leem `.env`
(`dotenvy`) e exigem `TIDAL_CLIENT_ID`/`TIDAL_CLIENT_SECRET`. Os argumentos são
parseados **antes** de carregar config, então erro de CLI não depende do
`.env`.

## 1. Visão geral

| Comando | Grupo | Requer token de usuário |
| --- | --- | --- |
| `status` | sessão | não |
| `login` | sessão | — |
| `logout` | sessão | — |
| `sync-token` | sessão legado | — |
| `import-token` | sessão legado | — |
| `search` | v1 | sim |
| `track` | v1 | sim |
| `playback` | v1 | sim |
| `probe` | v1 | sim |
| `v2-search` | v2 | sim |
| `v2-track` | v2 | sim |
| `v2-user` | v2 | sim |
| `v2-manifest` | v2 | sim |
| `v2-probe` | v2 | sim |
| `decrypt-probe` | legado | sim (INTERNAL/PARTNER) |
| `play` | áudio | sim (INTERNAL/PARTNER) |
| `queue` | áudio | sim (INTERNAL/PARTNER) |
| `devices` | áudio | não |

Execução (debug para validar lógica, release para ouvir):

```
cargo run -p talune-cli -- <comando>
cargo run --release -p talune-cli -- play <id> --quality LOSSLESS --seconds 10
```

## 2. Sessão

### `status`

Mostra `client_id`, secret mascarado (`abc...xyz`), `redirect_uri`, `country`,
`scopes` e estado dos tokens (presente/ausente, segundos até expirar, se há
refresh). Não imprime tokens.

```
$ talune status
client_id: <id do app de desenvolvedor>
client_secret: abc...xyz
redirect_uri: http://127.0.0.1:8788/callback
country: BR
scopes: playback user.read collection.read playlists.read search.read entitlements.read
tokens: presente · expira em 3540s · refresh=true
```

### `login`

OAuth PKCE com o app de desenvolvedor. Abre o navegador, sobe o callback em
`127.0.0.1:8788` (300 s de espera), salva em `%APPDATA%\Talune\tokens.json`.

```
$ talune login
Abra a URL para autorizar o Talune:
https://login.tidal.com/authorize?response_type=code...
login ok · client=<id> · expira em 3600s
```

Requisitos: redirect URI registrado; `TIDAL_CLIENT_UNIQUE_KEY` configurado
(sem ele: erro 1002); scopes em `TIDAL_SCOPES`.

### `logout`

Remove o arquivo de tokens. Saída: `tokens removidos`.

### `sync-token`

Caminho legado (ADR 0002). Lê o IndexedDB do TIDAL desktop oficial
(`%APPDATA%\TIDAL\IndexedDB\...indexeddb.leveldb`), pega o JWT
`INTERNAL`/`PARTNER` não expirado com `exp` mais distante e persiste. Sem
refresh: repetir quando expirar (~4 h).

```
$ talune sync-token
token sincronizado · expira em 14200s · scope=r_usr ...
```

Erros: `IndexedDB do TIDAL desktop não encontrado` (desktop ausente) ou
`nenhum token INTERNAL válido no IndexedDB` (sessão expirada). O desktop
oficial precisa estar instalado e logado. Viola ToS; risco de ban.

### `import-token --expires-in <segundos>` (default 3600)

Lê o token **apenas de stdin** (mínimo 20 chars), salva com `expires_at =
now + expires_in`, sem refresh token.

```
$ cat token.txt | talune import-token --expires-in 14400
token importado · 912 chars
```

Nunca passar token por argumento (fica no histórico do shell).

## 3. API v1 (legado)

Qualidade: `--quality/-q` com default `LOSSLESS`; valores aceitos pelo TIDAL:
`LOW`, `HIGH`, `LOSSLESS`, `HI_RES_LOSSLESS`.

### `search <query> --limit <n>` (default 5)

```
$ talune search "bob dylan" --limit 3
top: artist 80 — Bob Dylan
tracks (3/277)
      14234195  Hurricane — Desire
      11343638  Like a Rolling Stone — Highway 61 Revisited
albums (3/131)
      14219094  Blood On The Tracks — Bob Dylan
artists (3/49)
            80  Bob Dylan — artist
```

`top` é o melhor resultado por ranking local: match exato, prefixo, contém,
popularidade e peso por tipo. A busca consulta faixas, álbuns, artistas e
playlists em uma chamada. Acentos e caixa são ignorados no ranking. Quando não
há `top`, imprime `did you mean` com a sugestão do autocomplete ou com a
correção por distância de edição.

### `suggest <query> --limit <n>` (default 5)

```
$ talune suggest "bob" --limit 4
  artist           5927  Bob Marley & The Wailers
  album        93177826  Legend – The Best Of Bob Marley & The Wailers — Bob Marley & The Wailers
  track        22575252  Bob — Kathy Heideman
  playlist 8e910dda-...  Bob Marley Essentials
```

Usa `search/autocomplete` da TIDAL. Cada linha traz tipo, id, título e artista
quando houver.

### `track <id>`

```
$ talune track 123456
123456 · One More Time — Daft Punk
album: Discovery
duration: 320s
audio modes: STEREO
```

### `lyrics <id>`

```
$ talune lyrics 11343638
provider: MUSIXMATCH
timed: true
[00:10.92] Once upon a time, you dressed so fine
```

Imprime provedor, se a letra é sincronizada e o corpo. Letras sincronizadas
usam `[mm:ss.xx]` por linha.

### `mixes`

Lista os mixes da conta (`pages/my_collection_my_mixes`).

```
$ talune mixes
016415b...  My Daily Discovery — Songs by new and familiar artists...
002ef4ca...  My Mix 1 — The Band, George Harrison, The Beatles and more
```

### `mix <id> [--dry-run]`

Toca as faixas de `pages/mix`. `--dry-run` imprime os ids.

### `radio <id> [--limit 20] [--dry-run]`

Toca a rádio da faixa (`tracks/{id}/radio`). Mesmo seed de fila e histórico.

### `player <id>... [--quality] [--device] [--autoplay] [--events] [--exclusive]`

Comandos: `p`, `r`, `s <seg>`, `n`, `j <índice>`, `t` (repeat), `h`
(shuffle), `v <0-100>` (volume), `q`. `--autoplay` emenda a rádio no fim da
fila; `--events` imprime o stream de eventos; `--exclusive` opta por bit-perfect.

### `playback <id> --quality LOSSLESS`

Imprime campos do playbackinfo e resumo do BTS. A primeira URL aparece só como
`scheme://host/path` (query nunca é impressa).

```
$ talune playback 123456
track_id: Some(123456)
audio_quality: Some("LOSSLESS")
audio_mode: Some("STEREO")
asset_presentation: Some("FULL")
manifest_mime: Some("application/vnd.tidal.bts")
license_url: None
streaming_session_id: Some("...")
bts.mime_type: Some("audio/flac")
bts.codecs: Some("flac")
bts.encrypted: true
bts.urls: 3
primeira URL: https://.../...
```

`bts.encrypted: true` indica `encryptionKey` ou `keyId` (OLD_AES).

### `probe <id> --quality LOSSLESS`

Igual a `playback` + GET com `Range: bytes=0-4095` na primeira URL.

```
probe: 206 Partial Content · audio/flac · bytes 0-4095/31997058 · 4096 bytes
magic: [66, 4c, 61, 43]
```

`magic: [66, 4c, 61, 43]` é `fLaC` em texto plano. Se o manifest tiver `keyId`,
os bytes viram cifrados — usar `decrypt-probe` neste caso.

## 4. API v2 (openapi.tidal.com)

### `v2-search <query>`

`searchResults` com `include=tracks,albums,artists`. Imprime contagens por
relação e até 5 itens de cada, mais `included` (10 primeiros).

### `v2-track <id>` / `v2-user <id>`

JSON completo (`serde_json::to_string_pretty`) de `tracks/{id}` (com
`include=albums,artists`) e `users/{id}`.

### `v2-manifest <id>`

`trackManifests/{id}` com `adaptive=false`, `formats=FLAC_HIRES`,
`formats=FLAC`, `manifestType=MPEG_DASH`, `uriScheme=HTTPS`, `usage=PLAYBACK`.

```
$ talune v2-manifest 1550546
manifest id: 1550546
presentation: Some("PREVIEW")
preview_reason: Some("FULL_REQUIRES_HIGHER_ACCESS_TIER")
formats: Some(["FLAC"])
hash: Some("...")
uri: https://im-cf.manifest.tidal.com/...
drm: ausente
```

Token de app de desenvolvedor entrega `PREVIEW` (30 s); full exige access tier
maior.

### `v2-probe <id>`

`v2-manifest` + GET com `Range: bytes=0-4095` na URI DASH (MPD, não FLAC).

## 5. Legado: descriptografia

### `decrypt-probe <id> --quality LOSSLESS`

Playbackinfo → BTS → `keyId` → deriva chave OLD_AES → GET
`Range: bytes=0-4095` → decifra → imprime magic. Guarda: resposta com menos de
4 bytes gera erro (`resposta curta`).

```
$ talune decrypt-probe 123456
...
encrypted=true decrypted_magic=[66, 4c, 61, 43]
decrypt ok: FLAC
```

`decrypt ok: FLAC` confirma o caminho OLD_AES de ponta a ponta.

## 6. Áudio

### `play <id> --quality LOSSLESS [--seconds <n>] [--start <s>] [--device <id-ou-nome>] [--exclusive]`

Toca uma faixa. `--seconds` limita a duração; `--start` começa em N segundos;
`--device` escolhe a saída por ID estável ou nome. Sem `--exclusive`, usa WASAPI shared e marca
`SHARED (NÃO BIT-PERFECT)`; com a flag, tenta exclusivo e faz fallback avisado.

```
$ talune devices
0: Alto-falantes (Realtek(R) Audio)
1: iFi (by AMR) HD USB Audio Out

$ cargo run --release -p talune-cli -- play 123456 --device "iFi (by AMR) HD USB Audio Out" --seconds 10
device: iFi (by AMR) HD USB Audio Out · 44100 Hz · 2 ch · 16 bit · BIT-PERFECT
track 123456: 10.0s
```

Build **release** obrigatório: debug não decodifica rápido o suficiente.

### `resume [--quality LOSSLESS] [--seconds <n>] [--device <id-ou-nome>]`

Retoma a última fila persistida (`queue_state`). Usa qualidade, dispositivo e
ordem salvos; `--quality` e `--device` sobrescrevem. `--seconds` é orçamento
global.

```
$ talune resume --seconds 20
resume: 2 faixas a partir do índice 0
device: ... · 44100 Hz · 2 ch · 16 bit · BIT-PERFECT
```

### `queue <id>... --quality LOSSLESS [--seconds <n>] [--start <s>] [--device <id-ou-nome>] [--shuffle] [--seed <n>] [--dry-run]`

Toca a fila na ordem; prefetch da faixa seguinte em background; reabre o
dispositivo só quando o formato muda. `--seconds` é orçamento global;
`--start` vale só para a primeira faixa.

Com `--shuffle`, a ordem é gerada por seed de 32 bits e Fisher-Yates. A faixa
atual vira pivot e continua primeiro. O seed é impresso e pode ser repetido
com `--seed` para reproduzir a mesma ordem. `--dry-run` imprime a ordem e sai
sem tocar nem exigir token.

```
$ cargo run --release -p talune-cli -- queue 123456 123457 --seconds 20
device: iFi (by AMR) HD USB Audio Out · 44100 Hz · 2 ch · 16 bit · BIT-PERFECT
track 123456: 20.0s
track 123457: 20.0s

$ cargo run --release -p talune-cli -- queue 123456 123457 123458 --shuffle --seed 42 --seconds 20
shuffle: seed=42
device: iFi (by AMR) HD USB Audio Out · 44100 Hz · 2 ch · 16 bit · BIT-PERFECT
track 123456: 20.0s
```

### `shuffle <escopo> [id] [--seed <n>] [--dry-run] [--quality LOSSLESS] [--seconds <n>] [--device <id-ou-nome>]`

Escopos:

| Escopo | Fonte |
| --- | --- |
| `tracks` | faixas favoritas |
| `albums` | álbum favorito aleatório |
| `artists` | artista favorito, faixas salvas (`--catalog` usa top tracks) |
| `playlists` | playlist favorita aleatória |
| `album <id>` | faixas do álbum |
| `artist <id>` | top tracks do artista (`--library` usa faixas salvas) |
| `playlist <uuid>` | faixas da playlist |

Sem filtros locais, a biblioteca é a lista de favoritos da conta. O mesmo
seed escolhe o mesmo álbum/artista e a mesma ordem.

Filtros: `--downloaded`, `--label "<selo>"`, `--filter-quality LOW|HIGH|LOSSLESS`.
Exigem `talune library sync` antes.

Contexto de artista:

- `shuffle artists` → artista salvo, somente faixas salvas (biblioteca).
- `shuffle artists --catalog` → artista salvo, top tracks do catálogo.
- `shuffle artist <id>` → catálogo do artista (perfil).
- `shuffle artist <id> --library` → só faixas salvas desse artista.

Biblioteca:

```powershell
talune library sync      # espelha favoritos no SQLite
talune library stats
talune library labels    # selo via v2 providers
talune library index     # indexa downloads do cache
talune library reset
```

```
$ cargo run --release -p talune-cli -- shuffle albums --seed 7 --dry-run
picked: album 71204982 — A Lesson In Romantics (Anniversary Edition)
shuffle: seed=7
queue: 71204983 71204990 71204986 ...

$ cargo run --release -p talune-cli -- shuffle playlist 24266c89-9792-4ea0-90bd-891ec65fcd60 --seed 42 --dry-run
shuffle: seed=42
queue: ...
```

### `devices`

Lista dispositivos de render com `*` no padrão, índice, nome e ID. O ID é
estável entre reinícios; o nome pode mudar com driver/idioma. Não requer token.

### `cache <stats|path|prune|clear>`

Gerencia o cache de áudio:

```powershell
talune cache stats
talune cache path
talune cache prune
talune cache clear
```

`stats` mostra arquivos, bytes, orçamento e idades em segundos Unix. O limite
padrão é 8 GiB; `TALUNE_AUDIO_CACHE_BYTES` aceita `512M`, `4G`, etc.

### `daemon <método> [--params <json>] [--params-file <arquivo>]`

Cliente de referência do `taluned`. Conecta no named pipe `\\.\pipe\talune`,
faz o handshake e imprime o resultado. O daemon precisa estar rodando.
No PowerShell, use `--params-file` para evitar a remoção de aspas do JSON.

```powershell
talune daemon ping
talune daemon status
'{"query":"bob dylan","limit":3}' | Set-Content tmp\search.json
talune daemon search --params-file tmp\search.json
```

Métodos: `ping`, `status`, `play`, `pause`, `resume`, `stop`, `next`, `seek`,
`search`, `suggest`, `lyrics`, `devices.list`, `device.select`,
`exclusive.set`, `library.stats`, `cache.stats`, `cache.prune` e `cache.clear`.

```powershell
'{"device":"{0.0.0.00000000}.{...}"}' | Set-Content tmp\device.json
talune daemon device.select --params-file tmp\device.json
'{"enabled":true}' | Set-Content tmp\exclusive.json
talune daemon exclusive.set --params-file tmp\exclusive.json
```

## 7. Segurança e avisos

- `status` mascara o secret; nenhum comando imprime access token, refresh
  token ou query string de URL assinada.
- `import-token` aceita token só via stdin.
- `sync-token`/`decrypt-probe`/`play`/`queue` são o modo legado experimental
  (ADR 0002): exigem sessão do desktop oficial, violam ToS e risco de ban.
- Tokens ficam em `%APPDATA%\Talune\tokens.json`; `logout` remove.
