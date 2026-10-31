# ADR 0002 — Sessão oficial e OLD_AES no modo legado

Status: substituído em 2026-10-31 pelo [ADR 0012](0012-community-playback-drm-policy.md)
quanto ao `OLD_AES`. A sessão do desktop oficial (leitura e `sync-token`)
continua no modo legado experimental; a decifra foi removida.

## Contexto

O caminho oficial (developer app + v2/SDK) entrega apenas preview no desktop:
`FULL_REQUIRES_HIGHER_ACCESS_TIER`. O v1 documentado não está disponível para
apps third-party (`r_usr` internal-only).

O desktop oficial usa um client interno e recebe FLAC full. Esse FLAC usa
`encryptionType: OLD_AES` com `keyId`.

## Decisão

Para uso pessoal, o Talune pode operar em **modo legado experimental**:

- ler a sessão local do TIDAL desktop oficial;
- chamar `api.tidal.com/v1`;
- derivar a chave OLD_AES do `keyId`;
- decifrar o FLAC em streaming;
- tocar via saída exclusiva.

Esse modo é opt-in, não é o padrão e não será distribuído como produto pronto
sem uma decisão legal explícita.

## Limites

- Sem Widevine/FairPlay.
- Sem Atmos/vídeo.
- Sem redistribuir token, client id ou chave.
- Sem contornar proteção de serviços de terceiros.
- Token expira em ~4 h; a ponte de sessão precisa renovar.

## Consequências

- Viola os Termos de Serviço do TIDAL; risco de banimento.
- OLD_AES é criptografia legada de transporte, não Widevine; ainda assim, o uso
  pode ser questionado em algumas jurisdições.
- O caminho legado fica isolado no cliente v1 e pode ser removido sem afetar o
  modo oficial.
- Specs e CONSTRAINTS passam a refletir essa exceção explicitamente.
