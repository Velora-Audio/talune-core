# Constraints

Barra de qualidade obrigatória. Vale para humano e agente.

## Produto

- Windows desktop primeiro.
- Legacy v1 + FLAC no MVP.
- Sem MQA, sem Atmos, sem bypass de Widevine/FairPlay.
- OLD_AES removido; manifesto cifrado ou DRM recusa com erro tipado, sem
  chave, CDM ou opt-in.
- Bit-perfect precisa ser verificável, não marketing.

## Código

- Rust 2021, `cargo fmt`, `cargo clippy -D warnings`.
- Sem `unwrap()` em produção sem justificativa.
- Sem comentários novos, salvo protocolo complexo.
- Mudanças pequenas, commits atômicos.
- Nenhum segredo no repositório.

## Protocolo

- Toda operação de API usada vira fixture redigida.
- Nenhuma URL assinada em log.
- Nenhum token em log.
- Endpoint não documentado marcado como `legacy`; a feature flag de runtime está pendente.

## Áudio

- Sem resample silencioso.
- Troca de formato explícita.
- Fallback shared sempre avisado.
- Gapless testado com álbum contínuo.
- Bit-perfect só quando formato de saída == formato da faixa.

## UI

- Guidelines TIDAL: Nationale, preto, branco, ciano.
- Foco visível em teclado/TV.
- Contraste mínimo 4.5:1.
- Movimento 150–300 ms; respeitar reduced motion.

## Processo

- Spec antes de feature.
- Teste antes de considerar pronto.
- ADR para decisão estrutural.
- Review antes de merge.
- Nenhum release sem assinatura.
