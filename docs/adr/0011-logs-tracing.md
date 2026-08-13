# ADR 0011: tracing para logs

## Status
Aceito

## Contexto
Depurar problemas de rede (NAT, hole punching, relay) exige logs estruturados, com spans que
acompanham uma conexão/sessão ao longo de múltiplas tarefas assíncronas — logging de linha única
não é suficiente para reconstruir a sequência de eventos de um handshake distribuído entre duas
máquinas.

## Decisão
`tracing`, com `tracing-subscriber` no binário.

## Consequências
- Spans permitem correlacionar eventos de uma mesma conexão/sessão através de múltiplas tarefas
  tokio.
- Bibliotecas (`net`, `signal`, `audio`) apenas emitem eventos/spans via macros do `tracing`; a
  configuração do subscriber (formato, filtro por nível) vive só em `app`.
- O critério de aceite do M1 pede uma métrica logada de qual caminho de conexão foi usado (direto,
  IPv6 direto, ou relayed) — isso é um `tracing::info!` estruturado, não uma string solta.
