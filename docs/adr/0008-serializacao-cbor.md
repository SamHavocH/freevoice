# ADR 0008: CBOR (ciborium) para serialização

## Status
Aceito

## Contexto
Precisamos de um formato de serialização binário, compacto, com suporte a assinatura determinística
de bytes (necessário para verificar assinaturas Ed25519 sobre estruturas serializadas) e que
funcione bem em WASM — relevante a partir do M4, quando o estado passa a viver em contratos
Freenet.

## Decisão
CBOR via `ciborium`.

## Consequências
- Formato binário compacto, tipado, com boa história de uso no ecossistema Freenet (contratos e
  `freenet-scaffold` usam CBOR).
- Payloads assinados (o log append-only, por exemplo) serializam com `ciborium::ser::into_writer`
  para bytes determinísticos antes de assinar/verificar.
- Ao definir tipos que entram em contratos Freenet no M4 (`Summary`/`Delta`), campos que exigem
  ordem determinística devem usar `BTreeMap`/`BTreeSet`, nunca `HashMap`/`HashSet` — lição
  documentada no próprio ecossistema Freenet (River).
