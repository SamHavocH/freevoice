# ADR 0012: Windows como plataforma alvo primária

## Status
Aceito

## Contexto
A máquina de desenvolvimento principal é Windows. Precisamos de uma pilha de rede e áudio reais
para validar hole punching (M1) e latência de áudio (M2) — WSL2 foi descartado porque coloca a VM
atrás de um NAT virtual próprio (invalidando medições de rede) e roteia áudio por WSLg (invalidando
medições de áudio). macOS está fora de escopo. Linux é usado como segunda máquina de teste, exigida
pelo critério de aceite do M1 (dois processos em máquinas/NATs diferentes).

## Decisão
Toolchain MSVC (`stable-x86_64-pc-windows-msvc`) como alvo primário. Linux (`x86_64-unknown-linux-gnu`)
como segunda plataforma testada na CI e usada como segundo peer em testes de rede. macOS fora de
escopo. WSL2 nunca é usado para desenvolvimento ou teste deste projeto.

## Consequências
- CI roda em `windows-latest` e `ubuntu-latest`; quebrou em um dos dois, quebrou.
- `rustls` é preferido a `openssl` em qualquer dependência que ofereça a escolha, evitando a
  necessidade de `libssl-dev`/OpenSSL do sistema em qualquer uma das duas plataformas.
- Qualquer código específico de plataforma fica isolado atrás de `#[cfg(windows)]`/`#[cfg(unix)]`
  dentro do crate afetado, nunca espalhado pela lógica de domínio.
- Testes de hole punching/NAT no M1 precisam rodar em máquinas físicas ou VMs com rede real, nunca
  em WSL2.
