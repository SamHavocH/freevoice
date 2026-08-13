# ADR 0005: webrtc-rs para transporte de mídia

## Status
Aceito

## Contexto
O canal de mídia peer-to-peer precisa de ICE (descoberta e negociação de candidatos), DTLS-SRTP
(criptografia de transporte) e RTP (empacotamento de mídia). Implementar essa pilha do zero é
grande superfície de bugs de segurança e interoperabilidade.

## Decisão
`webrtc-rs`, uma implementação pura-Rust de WebRTC (ICE/DTLS-SRTP/RTP), construída sobre tokio.

## Consequências
- Reaproveita uma pilha ICE/DTLS-SRTP já testada, em vez de reimplementar handshakes de
  criptografia de transporte.
- Acopla o transporte ao runtime tokio (ver ADR 0003).
- A camada de sinalização (troca de SDP/candidatos ICE) é responsabilidade nossa — ver
  `crates/signal` e a trait `Signaling`.
