# ADR 0005 — Multi-repo e contrato versionado

Status: aceito em 2026-10-27; superado em 2026-11-04 pelo ADR 0002 da raiz.

> A topologia vigente tem cinco repositórios ativos: `talune-protocol`,
> `talune-core`, `talune-audio`, `talune-design` e `talune-client`.
> `talune-windows`, `talune-apple` e `talune-android` estão arquivados. As
> decisões abaixo sobre contrato versionado, tag e CI continuam válidas; a
> divisão por app nativo é histórica.

## Contexto

O produto precisa de UI nativa em Windows, macOS, iOS, Android e Android TV.
Um monorepo com uma pasta por aplicativo multiplica configuração, CI e
dependências. Ao mesmo tempo, o núcleo de autenticação, catálogo, biblioteca e
fila é o mesmo em todas as plataformas.

## Decisão

1. A raiz local não tem Git. Cada peça é um repositório independente.
2. `talune-protocol` é a única dependência compartilhada entre core e apps.
3. `talune-core` é portátil: sem UI, sem device de áudio e sem ciclo de vida de
   aplicativo.
4. `talune-windows` contém o engine WASAPI e o app WinUI 3. A fronteira entre
   eles é processo, não biblioteca.
5. `talune-apple` contém macOS e iOS em um repo, com dois targets e um pacote
   Swift compartilhado.
6. `talune-android` contém Android e Android TV em um repo, com flavors e
   módulos compartilhados.
7. `talune-design` é a fonte única de tokens e assets.
8. Cada app pina uma versão do core e do protocolo. Atualização é bump de tag,
   não sincronização de branch.
9. Distribuição usa GitHub Actions e GitHub Releases. Não existe servidor
   próprio.

## Consequências

Positivas:

- Um app não quebra o build de outro.
- UI e core evoluem em ritmos diferentes.
- Contrato testável por fixtures.
- CI menor por repositório.
- Histórico de produto separado do histórico de ferramentas internas.

Negativas:

- Refactor entre repos não é atômico. A ordem é protocolo, core, apps.
- Cada repo precisa de versão, changelog e pipeline.
- Asset privado de release exige token de leitura no CI.
- Mobile não atualiza o core sem atualizar o app.

## Alternativas descartadas

- Monorepo com `apps/*`: configuração e permissões compartilhadas demais.
- Core como daemon universal: mobile não comporta processo residente.
- UI cross-platform em Rust: contraria UI nativa.
- UI compartilhada cross-platform: contraria UI nativa.
