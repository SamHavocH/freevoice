# ADR 0001: Rust, edition 2021, workspace multi-crate

## Status
Aceito

## Contexto
Precisamos de uma linguagem com controle fino sobre memória e concorrência para um cliente P2P
que faz criptografia, I/O de rede assíncrono e processamento de áudio em tempo real, rodando
como aplicação desktop nativa.

## Decisão
Rust, edition 2021, organizado como workspace Cargo com múltiplos crates (`core`, `net`,
`signal`, `audio`, `app`).

## Consequências
- Sem garbage collector: previsibilidade de latência para o pipeline de áudio.
- `unsafe` só onde inevitável (bindings de libopus, cpal); o restante do código é seguro por
  construção.
- Workspace multi-crate força fronteiras de dependência explícitas — em particular, `core` não
  pode depender de `tokio` nem de I/O.
- Curva de aprendizado e tempo de compilação maiores que uma linguagem gerenciada; aceitamos essa
  troca pelo controle sobre o runtime de mídia.
