# ADR 0009: ed25519-dalek + x25519-dalek/AES-256-GCM para criptografia

## Status
Aceito

## Contexto
Precisamos de assinaturas para identidade de peer e autoria de mensagens/log, e de troca de
segredo + cifra simétrica para conteúdo que precisa de confidencialidade (a estrutura de chaves de
sala privada é adiada, mas a base criptográfica é definida agora).

## Decisão
- Assinaturas: `ed25519-dalek`.
- Acordo de chave: `x25519-dalek` (Diffie-Hellman em Curve25519).
- Cifra simétrica: AES-256-GCM sobre o segredo derivado.

## Consequências
- Curve25519 para ambos os papéis (assinatura e ECDH) é o par padrão de fato no ecossistema Rust
  e no próprio Freenet/River.
- AES-256-GCM exige nonce único por mensagem — qualquer código que cifra tem essa obrigação
  explícita.
- Nenhuma sala privada nem criptografia de conteúdo entra no MVP (fora de escopo); esta ADR fixa
  as primitivas que serão usadas quando essa camada for construída, para não haver retrabalho de
  escolha de algoritmo depois.
