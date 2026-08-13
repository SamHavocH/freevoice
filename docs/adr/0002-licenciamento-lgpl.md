# ADR 0002: Licença LGPL-3.0-only

## Status
Aceito

## Contexto
O objetivo de longo prazo do projeto é rodar sobre a rede Freenet. Todo o ecossistema Freenet
relevante é LGPL: `freenet-stdlib` e `freenet-macros` são LGPL-3.0-only, `freenet-scaffold` é
LGPL-2.1-only, e `freenet-stdlib` se torna dependência obrigatória do cliente a partir do M4.
Além disso, River — a implementação de referência de cliente Rust/Dioxus para Freenet — é
LGPL-3.0, e queremos poder copiar e adaptar código dela quando fizer sentido.

Consideramos duas alternativas:
- **MIT/Apache-2.0 dual**: máxima permissividade, mas incompatível com o objetivo de eventualmente
  copiar/reaproveitar código do River sem reescrever do zero, e não alinhado à norma do ecossistema
  Freenet.
- **AGPL-3.0**: forte copyleft de rede, mas não é a licença do stdlib/scaffold que vamos consumir, e
  seria mais restritiva do que necessário para um cliente desktop.

## Decisão
LGPL-3.0-only para todo o workspace.

## Consequências
- Copiar código do River é permitido e esperado quando for a via mais rápida para algo já resolvido
  lá; toda cópia é registrada em `NOTICE` (arquivo, origem, commit) e mencionada no commit.
- Nenhuma dependência com licença mais restritiva ou incompatível pode entrar no workspace — nada de
  AGPL, nada proprietário, nada sem licença declarada. `cargo-deny` roda na CI desde o M0 com
  allowlist explícita (`deny.toml`) e quebra o build no dia em que uma dependência transitiva trouxer
  algo fora dela.
- Isso fecha a porta, de saída, para: (a) distribuir o cliente embarcado dentro de um produto
  proprietário sem disponibilizar as modificações da lib sob LGPL, e (b) trocar para uma licença mais
  permissiva no futuro sem reescrever ou obter permissão dos contribuidores — LGPL-3.0-only não tem
  cláusula "or later".
- Mantém compatibilidade total com o ecossistema Freenet, o que é pré-requisito para o M4.
