# ADR 0010: thiserror nas libs, anyhow nos binários

## Status
Aceito

## Contexto
Precisamos de uma convenção única de tratamento de erros através de vários crates de biblioteca
mais um binário final.

## Decisão
`thiserror` para tipos de erro em `core`, `net`, `signal`, `audio` (erros tipados, que o chamador
pode fazer pattern match). `anyhow` apenas em `app` (binário), onde erros só precisam ser
propagados e reportados, não distinguidos por tipo.

## Consequências
- Bibliotecas expõem enums de erro específicos e estáveis; consumidores (inclusive fora deste
  workspace, se algum crate for publicado) podem tratar casos individualmente.
- O binário usa `anyhow::Result` e `?` livremente sem precisar definir um enum de erro
  "guarda-chuva".
- `unwrap`/`expect` são proibidos fora de testes e de `main` (ver invariantes de segurança) —
  isso é ortogonal a esta ADR, mas reforça o mesmo objetivo: erros sempre tratados ou propagados
  explicitamente.
