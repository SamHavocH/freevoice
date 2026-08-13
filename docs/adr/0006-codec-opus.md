# ADR 0006: Opus via audiopus para codec de áudio

## Status
Aceito

## Contexto
Precisamos de um codec de voz de baixa latência, boa qualidade em banda estreita de rede, e
suporte a taxa de bits variável — padrão de fato para chat de voz em tempo real (é o codec do
WebRTC).

## Decisão
Opus, através do binding `audiopus` (libopus vendorizado/compilado do fonte via CMake, sem
depender de vcpkg — ver M-1 no README/CLAUDE.md).

## Consequências
- Boa qualidade de voz mesmo em conexões ruins, com controle de taxa de bits e forward error
  correction nativos do Opus.
- Build nativo (C) exige toolchain de C++/CMake na máquina de desenvolvimento e na CI — não é uma
  dependência pura-Rust.
- Cancelamento de eco (AEC) fica fora do escopo do MVP: o pipeline de áudio tem um slot explícito
  (trait vazia + implementação no-op) para o AEC entrar depois, sem integrar
  `webrtc-audio-processing` agora.
