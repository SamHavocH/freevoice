# ADR 0007: cpal para captura e reprodução de áudio

## Status
Aceito

## Contexto
Precisamos de acesso multiplataforma a dispositivos de entrada/saída de áudio (microfone e
alto-falante/fone), com uma API Rust segura sobre as APIs nativas do SO.

## Decisão
`cpal`. No Windows usa WASAPI sem dependência externa; no Linux usa ALSA.

## Consequências
- Nenhuma dependência de sistema adicional no Windows (WASAPI já é parte do SO).
- No Linux, exige `libasound2-dev` na máquina de build.
- O MVP assume uso de fone de ouvido (sem AEC — ver ADR 0006) e a UI deve exibir esse aviso.
