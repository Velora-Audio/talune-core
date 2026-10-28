# Workspace

A raiz `Velora Audio` é um repo meta; cada peça é um repositório independente.

## Manifesto

`talune.workspace.json` lista os repos e a versão conhecida boa.

## Bootstrap

```powershell
.\workspace\bootstrap.ps1
.\workspace\bootstrap.ps1 -Pull
```

O script clona o que falta e, com `-Pull`, atualiza para a versão do manifesto.

## Regra

- Mudança de contrato: `talune-protocol` primeiro.
- Implementação: `talune-core`.
- Cliente: por último.
- A versão do manifesto só muda depois que o conjunto passou no CI.

## Publicação

```powershell
gh auth login -h github.com -s repo,read:org
.\workspace\publish.ps1 -Owner velora -DryRun
.\workspace\publish.ps1 -Owner velora -IncludeWorkspace
```

O script cria repo privado, adiciona `origin`, faz push de `main` e das tags.
A org precisa existir antes.
