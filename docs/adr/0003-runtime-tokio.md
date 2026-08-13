# ADR 0003: tokio como runtime assíncrono

## Status
Aceito

## Contexto
O cliente precisa de I/O de rede concorrente (sinalização, ICE, DTLS-SRTP, RTP) e I/O de disco
não bloqueante, coordenados com a UI e o pipeline de áudio.

## Decisão
`tokio` como runtime async em todo código com I/O (`net`, `signal`, `app`). `webrtc-rs` já é
construído sobre tokio, o que torna essa a escolha de menor atrito.

## Consequências
- `core` permanece livre de tokio por design (ADR 0001) — é a fronteira que mantém a lógica de
  domínio testável sem um executor.
- Dependemos do modelo de tarefas do tokio para paralelismo de I/O; CPU-bound work (Opus, VAD)
  deve evitar bloquear o executor (usar `spawn_blocking` quando necessário).
