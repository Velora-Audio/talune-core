# Buffer progressivo

Status: **não implementado**. Documento de alvo, sem código correspondente.

Data: 2026-10-31.

## 1. Problema

O core já toca DASH FLAC por segmento, mas o caminho padrão ainda baixa a
faixa inteira antes de tocar e não consegue ler BTS de forma progressiva. Isso
mantém três custos:

- primeiro som espera o arquivo inteiro no modo `Buffered`;
- RAM proporcional ao arquivo decodificado;
- BTS não tem seek remoto, retomada por byte nem leitura enquanto baixa.

Um cliente de referência externo sob licença MIT resolve isso com download
progressivo: leitura por `Range`, spill em disco, retomada, refresh de URL e
leitura enquanto os bytes chegam. O Talune ainda não tem esse módulo.

## 2. Estado atual

| Caminho | O que faz | Limite |
| --- | --- | --- |
| `StreamMode::Buffered` | `prepare` baixa BTS/DASH inteiro, depois decodifica | sem primeiro som antecipado |
| `StreamSource` | DASH FLAC por segmento, ring PCM de 3 s | só DASH FLAC; opt-in |
| `fetch_audio` | retry de download por `Range` após falha | não é leitura progressiva |
| `PartWriter` | write-through de DASH em `.part` | só caminho segmentado |
| `FileSource` | arquivo local/cache | depende de download completo |

O que já existe é **streaming segmentado de DASH FLAC**. Não é o buffer
progressivo de arquivo inteiro do cliente de referência.

## 3. Alvo

Criar um `Download` progressivo reutilizável pelo BTS e pelo DASH:

1. Abrir uma URL e começar a entregar bytes antes do fim.
2. Manter intervalos recebidos e permitir leitura de qualquer byte já baixado.
3. Se a leitura passar do que chegou, pedir `Range` a partir do primeiro byte
   ausente.
4. Se a conexão cair, reconectar e continuar do mesmo byte.
5. Se a URL expirar, pedir URLs novas ao catálogo e continuar no mesmo offset.
6. Gravar em arquivo spill quando o tamanho passar de um limite de RAM.
7. Promover o spill a cache completo apenas quando todo o stream chegar.
8. Cancelar download e decode sem bloquear a thread de áudio.
9. Expor progresso, bytes disponíveis e stalls para o player e para o
   protocolo.

## 4. Desenho proposto

Módulo novo: `crates/talune-playback/src/stream/buffer.rs`.

Peças:

- `Body`: bytes em memória ou spill em disco.
- `Ranges`: intervalos recebidos, ordenados e fundidos.
- `Download`: leitura com espera por bytes, seek por offset e cancelamento.
- `Fetch`: transporte HTTP com `Range`, timeout, retry e refresh de URL.
- `Meter`: bytes, tempo e stalls para adaptative streaming.
- `Finished`: entrega do arquivo completo para `cache::store` ou store
  offline.

Integrações:

- `StreamSource` deixa de montar segmentos manualmente e passa a ler um
  `Download` de bytes contínuos para DASH FLAC.
- BTS FLAC usa o mesmo `Download`.
- `prepare` pode devolver um `FileSource` cedo, enquanto o download continua
  em background, desde que o formato já seja conhecido.
- O cache só recebe o arquivo depois de `Finished`; `.part` continua sendo o
  estado parcial.
- O player recebe `Pull::Pending` enquanto o buffer está vazio e aberto, como
  já acontece no ring PCM.

## 5. Critérios de aceite

Quando implementado, o buffer só é considerado pronto com todos estes itens:

- BTS FLAC 16/44.1 começa a tocar sem baixar a faixa inteira.
- BTS FLAC 24/96 e 24/192 idem, em release.
- Seek de 30 s em BTS não baixa os bytes anteriores ao alvo; usa `Range`.
- Queda de rede de 10 s não mata a faixa; retoma no primeiro byte ausente.
- URL assinada expirada é renovada pelo catálogo e o download continua.
- Servidor que ignora `Range` e devolve 200 reinicia o buffer sem duplicar
  bytes.
- Servidor que devolve 206 com `Content-Range` inesperado falha de forma
  explícita; nunca concatena offset errado.
- 416 só é aceito quando o buffer já está completo; caso contrário, erro.
- Memória do processo não cresce com o tamanho da faixa além do limite
  configurado; o restante vai para spill.
- `.part` é removido em cancelamento e promovido atomicamente no fim.
- Nenhum token, URL assinada ou header `Authorization` aparece em erro/log.
- Cancelar durante abertura, seek, retry ou decode não deixa thread presa.
- Testes locais cobrem 200, 206, 416, corpo truncado, conexão recusada,
  timeout, URL expirada, cancelamento e retry.

## 6. Plano de teste

Testes automatizados, sem device:

1. Servidor local entrega 200 completo.
2. Servidor entrega 206 por `Range` em duas metades.
3. Servidor ignora `Range`, devolve 200 e o cliente reinicia.
4. Servidor devolve 206 com `Content-Range` errado; cliente recusa.
5. Corpo truncado; cliente retoma no byte correto.
6. 416 com buffer incompleto; erro.
7. 416 com buffer completo; sucesso.
8. URL expirada; refresh devolve URL nova; download continua.
9. Cancelamento durante espera; thread encerra.
10. Spill acima do limite de RAM; bytes e hash iguais ao arquivo completo.
11. BTS e DASH produzem o mesmo PCM de referência depois do buffer.

Teste manual, com DAC, depois do buffer implementado:

- tocar BTS 16/44.1, 24/96 e 24/192;
- buscar 30 s à frente;
- derrubar Wi-Fi/rede por 10 s;
- trocar device no meio;
- repetir em `exclusive` e `shared`.

## 7. Fora de escopo

- UI de download/offline.
- Exportar áudio para arquivo de usuário.
- DRM, Atmos, vídeo e plugins.
- Buffer progressivo no mobile; lá o player nativo resolve o ticket.
- Mudar o default de `Buffered` para progressivo antes da matriz acima.

## 8. Relação com cliente de referência externo

Um cliente externo sob licença MIT é a referência de comportamento para buffer
e store. O desenho do Talune deve ser próprio e menor, limitado ao que o core
precisa. Não copiar auth, client ID ou o monólito.
