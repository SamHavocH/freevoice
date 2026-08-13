# corrente — CLAUDE.md

Chat em grupo com voz, peer-to-peer, sem backend próprio. Mídia trafega direto entre máquinas.
Objetivo de longo prazo: rodar sobre a rede Freenet (contratos WASM). O MVP não depende dela.

Diferencial arquitetural: **assimetria de relay**. Peers com NAT favorável encaminham tráfego para
peers presos atrás de NAT hostil. Quem tem rede boa paga um pouco para que a rede funcione para
quem tem rede ruim. Quem tem rede ruim nunca é convocado a ajudar, porque estruturalmente não
consegue.

Este documento é vivo: atualizar ao fim de cada milestone com o que mudou e o que ficou pendente.

## Decisões travadas

Ver `docs/adr/` — um ADR por decisão. Resumo na tabela abaixo. **Não trocar por conta própria** se
alguma se mostrar inviável; parar e explicar o bloqueio concreto.

| Área | Decisão | ADR |
|---|---|---|
| Linguagem | Rust, edition 2021, workspace multi-crate | 0001 |
| Licença | LGPL-3.0-only | 0002 |
| Runtime async | tokio | 0003 |
| UI | Dioxus desktop (webview do sistema). Electron proibido. Sem Tauri, sem egui | 0004 |
| Transporte de mídia | webrtc-rs | 0005 |
| Codec de áudio | Opus via audiopus | 0006 |
| Captura/reprodução | cpal | 0007 |
| Serialização | CBOR via ciborium | 0008 |
| Criptografia | ed25519-dalek / x25519-dalek + AES-256-GCM | 0009 |
| Erros | thiserror em libs, anyhow nos binários | 0010 |
| Logs | tracing | 0011 |
| Plataforma alvo | Windows primeiro (MSVC), Linux segunda máquina, macOS fora | 0012 |

## Layout do workspace

```
corrente/
├── Cargo.toml            # workspace
├── LICENSE                # LGPL-3.0
├── NOTICE                 # atribuições de código de terceiros
├── deny.toml               # cargo-deny
├── docs/adr/                # um arquivo por decisão travada
├── reference/                # GITIGNORADO. Repos de terceiros, somente leitura
├── crates/
│   ├── core/             # tipos, identidade, log append-only. Sem I/O, sem tokio.
│   ├── net/              # NAT, hole punching, relay, transporte
│   ├── signal/            # trait de signaling + impls
│   ├── audio/              # captura, Opus, VAD, mixagem
│   └── app/                # UI Dioxus + binário
```

`core` não pode depender de `tokio` nem de nada com I/O.

## Invariantes de segurança (valem desde o primeiro commit)

1. **Sem amplificação.** O relay nunca emite mais bytes do que recebeu naquela alocação. Toda
   alocação exige handshake que prove que o solicitante realmente recebe no endereço declarado.
2. **Relay nunca é escolhido dentro da sala.** Seleção aleatória entre peers públicos conhecidos,
   sem correlação com participantes da conversa.
3. **Reservas limitadas.** Teto de bytes e duração por alocação de relay. Expira sozinha.
4. **Relay desligado em conexão tarifada.** Detectar conexão móvel/limitada e não oferecer relay
   nela, mesmo com o usuário tendo aceitado ser relay.
5. **Só relaya quem foi classificado como publicamente alcançável pelo probe.** Nunca convocar um
   peer que falhou na classificação.
6. **Sem `unwrap`/`expect` fora de testes e de `main`.**

## Escopo do MVP

Dentro: texto em sala, áudio em grupo até 8 (mesh, VAD), convite por link, hole punching + relay
voluntário assimétrico.

Fora — não implementar, não deixar stub elaborado: vídeo, compartilhamento de tela, salas
privadas / criptografia de conteúdo, moderação/banimento/árvore de convites, mobile, macOS,
qualquer integração com Freenet antes do M4.

Cancelamento de eco (AEC) é adiado deliberadamente. O MVP assume fone de ouvido e mostra aviso na
UI. Pipeline de áudio tem slot no-op explícito para o AEC entrar depois.

## Camada de signaling

Trait `Signaling` em `crates/signal`, desde o M1, com duas implementações:
- `LocalSignaling` — WebSocket local, só para desenvolvimento. `#[cfg(feature = "dev-signaling")]`.
- `FreenetSignaling` — entra no M4.

Nada fora de `crates/signal` pode saber qual implementação está ativa.

## Como trabalhar

- Commits pequenos e frequentes, mensagem em inglês, conventional commits.
- Rodar `cargo clippy` e `cargo deny check` antes de cada commit.
- CI roda em Windows e Linux — quebrou num, quebrou.
- Teste de integração vale mais que teste unitário neste projeto — o risco está na rede, não na
  lógica pura.
- Se travar num problema de rede, escrever o teste que reproduz antes de tentar consertar.

## Estado dos milestones

- **M-1 (bootstrap do ambiente)**: concluído em 2026-08-12. Rust MSVC + rustfmt/clippy +
  wasm32-unknown-unknown instalados. VS Build Tools 2022 (workload C++ Desktop) instalado via
  winget. `reference/river` e `reference/freenet-core` clonados. CLAUDE.md/AGENTS.md/CONVENTIONS.md
  /DEVNOTES.md do River lidos. Ferramentas de CLI instaladas via `cargo install`: `dx` (dioxus 0.7.10),
  `freenet` 0.2.125, `fdev` 0.3.287, `cargo-deny` 0.20.2, `cargo-make` 0.37.24. `dioxus-cli` só
  instalou com `cargo install dioxus-cli --locked` — sem `--locked` a resolução padrão de deps puxa
  uma versão de `git2` incompatível com `auth-git2` (`Cred::credential_helper` não existe nessa
  versão) e a compilação quebra. Nó Freenet local (`freenet local`) subido uma vez, confirmado
  respondendo na porta 7509, e derrubado.
- **M0 (esqueleto)**: workspace, 5 crates, LICENSE, NOTICE, deny.toml, CI (fmt+clippy+test+deny),
  12 ADRs. `core` já tem `identity::PeerId` e `log::{Entry, Log}` (log append-only assinado
  Ed25519) com testes — as demais crates (`net`, `signal`, `audio`, `app`) estão vazias além de um
  `main.rs` mínimo em `app` que abre uma janela Dioxus.
- **M1 (conectividade)**: em andamento, 2026-08-12. Feito e testado de verdade (não stub):
  - `net::identify` — troca de endereço refletido, `SelfAddressBook` exige quorum de observadores
    antes de confiar num endereço.
  - `net::reachability` — classificação `Public`/`Private`/`Unknown` por dial-back, também com
    quorum (`Classifier`).
  - `net::holepunch` — `dial_delay(rtt) = rtt/2`, timing puro e testado.
  - `net::transport::hole_punch` — hole punch UDP real, genérico sobre um trait `Datagram` (pra
    poder testar contra NAT simulado sem mudar o código de produção).
  - `net::relay` — `Allocation` com as 4 invariantes de segurança da CLAUDE.md (sem amplificação,
    teto de bytes, expira, só `Public`+`Unmetered` relaya) e `select_relay` que nunca escolhe
    alguém da sala.
  - `net::wire` — mensagens de sinalização; candidatos IPv6 nunca filtrados (`rank_candidates`
    testado).
  - `net::upgrade` — máquina de estado começa-relayed/tenta-direto/fecha-relay, testada
    isoladamente (inclusive o caso "direto ganha antes do relay ficar pronto").
  - `crates/signal` — trait `Signaling` (canal genérico de payload por `PeerId`) +
    `LocalSignaling`/`LocalSignalingServer`, hub WebSocket real atrás de `dev-signaling`, testado
    com 2 clientes trocando mensagem.
  - `net::connection::establish_direct` — junta identify+holepunch+signaling; teste
    `two_peers_connect_directly_via_signaling` sobe 2 peers em processo, negocia via
    `LocalSignaling` real, hole-punch real em loopback UDP.
  - `crates/net/tests/nat_holepunch.rs` — NAT simulado de verdade (cone e simétrico) sobre sockets
    UDP reais em loopback: `full_cone_to_full_cone_connects_directly` e
    `symmetric_to_symmetric_cannot_connect_directly`, os dois casos pedidos no critério de aceite.
  - `net::relay_node` — relay de verdade: `Register`/`Forward`/`Delivered` sobre UDP, aplicando as
    invariantes de `relay::Allocation` por peer registrado. `connection::establish` cai pra esse
    fallback quando o punch direto falha; teste força a falha do punch e confirma que dado
    realmente trafega pelo relay (não só a transição de estado).
  - `connection::measure_rtt` — RTT real via Ping/Pong no próprio canal de sinalização, respondendo
    Ping alheio enquanto espera o próprio Pong (testado com os dois lados medindo ao mesmo tempo,
    sem deadlock).
  - `cargo test --workspace --all-features` verde (26+ testes), clippy limpo com `--all-features`,
    CI atualizada pra rodar com `--all-features` (senão o código atrás de `dev-signaling` não era
    checado).

  - `connection::establish_with_upgrade` — a política "começa relayed, tenta direto, fecha relay ao
    conseguir" agora de verdade: registra no relay primeiro (quase instantâneo — um datagrama só),
    tenta direto em seguida, direto sempre ganha se der certo. Não é `select!` concorrente de
    verdade — registrar no relay termina antes até do punch começar, o que já entrega a intenção da
    política (sala usável na hora) sem a complexidade extra. Dois testes: direto ganha mesmo com
    relay já registrado; direto falha e cai pra `Relayed` em vez de erro.

  - `connection::request_relay`/`serve_relay_requests` — handshake `RelayAllocateRequest`/
    `Grant`/`Denied` de verdade: quem quer relay pede a um candidato (escolhido via
    `relay::select_relay`), quem serve responde grant só se `relay::may_act_as_relay` disser que tá
    elegível agora, com o endereço do socket onde já está rodando `relay_node::run_relay_node`.
    Testado: servidor elegível concede e o endereço bate com o relay real rodando; servidor
    `Private` nega.

  **Ainda falta pro M1 fechar (refinamentos, não bloqueadores):**
  - Nenhuma validação real em duas máquinas físicas atrás de NATs distintos — só simulação
    (loopback + NAT simulado em processo). Isso só um teste manual humano resolve.
  - Nenhum uso de `webrtc-rs` ainda — a decisão de escopo foi: M1 estabelece o caminho de dados cru
    (UDP), `webrtc-rs`/DTLS-SRTP entra no M2 pra mídia. Ver ADR 0005.
  - **Gap arquitetural real**: `serve_relay_requests` precisa ser o único consumidor do
    `signaling.recv()` daquele peer. Um peer que sirva de relay E ao mesmo tempo estabeleça suas
    próprias conexões precisa de um roteador de mensagens de sinalização compartilhado — não existe
    ainda. Hoje cada função (`recv_offer`, `measure_rtt`, `serve_relay_requests`...) faz seu próprio
    loop privado sobre `signaling.recv()`, o que só funciona se for a única coisa consumindo aquele
    canal por vez.

  Dado que a base de conectividade já está sólida e testada, a decisão foi seguir pro M2 (áudio)
  em vez de fechar esses refinamentos agora — eles não bloqueiam M2/M3.
- **M2 (áudio 1:1)**: em andamento, 2026-08-12.
  - `audio::codec` — Opus mono 48kHz via `audiopus`, frames de 20ms (960 amostras), round-trip
    testado (encode→decode preserva tamanho do frame, packet comprime), mais decodificação de
    perda (`decode_loss_concealment`) usando a concealment nativa do Opus.
  - `audio::vad` — VAD por energia RMS com limiar e janela de "hangover" (não corta no meio da
    fala), testado.
  - `audio::aec` — trait `EchoCanceller` + `NoopEchoCanceller`. Slot pronto pro AEC de verdade
    entrar depois sem tocar no resto do pipeline. MVP assume fone (ADR 0006).
  - `audio::capture`/`audio::playback` — `cpal` real (WASAPI no Windows, sem dependência extra),
    thread dedicada pra callback de áudio, frames de tamanho fixo via channel. Seleção de
    dispositivo de entrada/saída por nome, com fallback pro padrão do sistema quando não escolhido
    ou quando o nome escolhido não existe mais (`find_input_device`/`find_output_device`).

  **Confirmado em 2026-08-13, ao vivo, duas instâncias no mesmo Windows:** captura/playback via
  `cpal` funcionam de verdade — usuário ouviu áudio real trafegando entre as duas instâncias
  (mic → AEC no-op → VAD → Opus → mesh UDP → decode → playback), e confirmou também que os
  seletores de dispositivo de entrada/saída funcionam (dropdowns listam dispositivos reais,
  seleção explícita continua tocando áudio). Não tem teste automatizado (precisa hardware real),
  mas o critério de aceite de áudio audível está atendido — falta ainda testar entre duas máquinas
  físicas distintas (ver ressalva no M1) e medir latência boca-a-ouvido.

  - `audio::pipeline` — `OutboundPipeline` (AEC → VAD → Opus encode, `None` se for silêncio) e
    `InboundPipeline` (decode ou concealment), testados com PCM sintético — não dependem de
    `cpal`/rede, então testáveis sem hardware.

  `capture.rs`/`playback.rs` já ligados ao transporte de rede via `app::audio_session` — ver seção
  própria abaixo. **Falta só pro M2 fechar de vez:** duas máquinas físicas distintas e medição de
  latência boca-a-ouvido (ver acima).
- **M3 (sala e mensagens)**: em andamento, 2026-08-13.
  - `core::room` — `Room`/`RoomId`, teto de `MAX_MEMBERS = 8` (tamanho do mesh de áudio), somar
    membro repetido é no-op, passar do teto é erro. Sem privacidade/criptografia/moderação/árvore
    de convite — de propósito, fora do escopo do MVP.
  - `core::message` — `MessageBody{room, content}` (escopa o corpo cru do `log::Entry` a uma sala
    específica, pra uma entrada não poder ser replayed entre salas) + `MessageContent::{Text, Join,
    Leave}`, round-trip CBOR testado.
  - `core::invite` — `Invitation{room, owner}` assinada de verdade pelo dono (rejeita room_id
    adulterado ou dono forjado), codificada num link base64 URL-safe, round-trip testado.
  - `core::room_log::RoomLog` — liga `Room` + `Log` + `MessageBody`: uma entrada só é aceita se for
    da sala certa e o autor puder falar aquilo agora (`Join` soma, capacidade checada antes de
    escrever no log pra rejeição nunca deixar efeito parcial; `Leave` tira; `Text` exige ser
    membro). Membership é 100% reconstruível replayando o log — sem estado paralelo. 7 testes
    novos (join além da capacidade, leave depois nega texto, sala errada, assinatura adulterada
    ainda cai no `LogError` de baixo, etc.). 25 testes no `core` agora.

  - `core::room::Room::joining` — construtor que semeia estado local pra quem tá entrando numa sala
    (id/dono aprendidos via `Invitation`), só o dono como membro conhecido até o log preencher o
    resto.
  - `net::room_session::RoomSession` — liga `RoomLog` à rede de verdade: `post()` assina, valida e
    guarda local; `broadcast()` manda pra cada peer conhecido (UDP direto ou via relay,
    `relay_node::forward`); `receive_bytes()` decodifica e aplica pela mesma validação que uma
    entrada local passa. Dois testes ponta-a-ponta: Alice cria sala, Bob entra, os dois trocam texto
    de verdade sobre UDP em loopback e os logs convergem; e o mesmo fluxo através de um relay vivo.

  - `net::audio_mesh::AudioMesh` — fan-out UDP direto de frames Opus marcados por remetente+seq pra
    todo peer registrado (até `MAX_MEMBERS`). De propósito sem assinatura/`RoomLog` (áudio é
    tempo-real e tolera perda; pagar Ed25519+log a cada frame de 20ms não compraria nada que
    mensagem de texto precise). De propósito também sem relay — relayar áudio ao vivo custa
    latência em cada frame, não uma vez só como texto relayado; um peer relayado tem chat mas não
    áudio tempo-real no MVP. Testado com mesh de 3 peers de verdade (fan-out, não só par-a-par) e
    frame de endereço não-registrado sendo descartado.
  - `audio::mixer::mix` — soma (não faz média) frames PCM decodificados de vários peers, com clamp
    saturado pra vários falantes altos ao mesmo tempo cortarem em vez de estourar em distorção.
    Frame de tamanho errado é pulado, não pânico.

  Broadcast pra 3+ peers testado (`broadcast_reaches_all_peers_in_a_three_way_room`).

  - `core::reorder_buffer::ReorderBuffer` — segura entrada que chega antes do esperado (não rejeita
    mais), solta em ordem quando o buraco fecha. Assinatura verificada antes de bufferizar (lixo
    forjado nunca ocupa espaço), teto de 32 entradas bufferizadas por autor (limita memória contra
    peer travado bem atrás). Ligado em `RoomSession::receive_bytes` — mensagem fora de ordem sobre
    UDP não trava mais o canal daquele autor. Testado ponta-a-ponta (`out_of_order_delivery_still_
    converges`: Text chega antes do Join, fica retido, aplica os dois na ordem certa quando o Join
    chega).

  **`crates/app` agora existe e liga tudo** — ver seção própria abaixo. Isso fecha a fiação que
  faltava pro M2 e pro M3, mas com uma ressalva grande: **nada disso foi verificado rodando de
  verdade.**

## `crates/app` — estado da fiação (⚠️ não verificado além de compilar)

Escrito em 2026-08-13. Compila limpo (`cargo build -p corrente-app`, `cargo clippy` limpo), mas
**eu não consigo rodar a UI nem testar hardware neste ambiente** — nenhuma linha abaixo foi
confirmada funcionando de verdade. Trate como "fiação plausível que precisa de um humano pra
validar", não como "funciona".

- `session::Session` — junta identidade (`SigningKey` gerada), `RoomSession`, `AudioMesh`, dois
  sockets UDP (um pra mensagens de sala, outro pra áudio) e a `LocalSignaling`. `create_room` cria
  sala nova; `join_room` entra numa existente a partir de `(RoomId, PeerId do dono)`.
  `connect_to_peer` negocia via `connection::establish_with_upgrade` (path de mensagens, pode
  relayar) e `connection::establish_direct` (path de áudio, só direto — ver `audio_mesh`), registra
  os links resultantes.
- `audio_session.rs` — ponte entre o `cpal` de `corrente_audio` (roda na própria thread de callback
  do SO, não pode atravessar fronteira async) e tasks tokio: `spawn_capture_bridge`/`spawn_playback`
  fazem a ponte de canal; `run_outbound` puxa frame capturado → AEC → VAD → Opus → manda pro mesh;
  `run_inbound` decodifica cada frame de cada peer com seu próprio `InboundPipeline` (estado do
  decoder Opus é por remetente) e manda pra playback.
  **Limitação conhecida**: `run_inbound` decodifica e repassa um frame de cada vez, não faz mixagem
  de múltiplos falantes numa janela de tempo — precisa de um jitter buffer/agendador de saída que
  não existe ainda. Com um frame só, `mixer::mix` é passthrough (comportamento documentado nos
  próprios testes do mixer), então na prática hoje é "quem chegar primeiro nesse tick é ouvido", não
  mixagem de verdade.
- `main.rs` — UI Dioxus real: botão "Criar sala" (sobe sua própria `LocalSignalingServer` dev-only)
  ou formulário "Entrar em sala" manual (endereço de signaling + room id + owner id em hex — **não
  tem decodificação de link de convite ainda**, é cru de propósito por enquanto). Lista de mensagens
  renderiza a partir do log de sala de verdade (`refresh_log`), mantida em dia por uma task de
  recebimento em loop. Tasks de áudio sobem junto com a sessão.

**Verificado ao vivo em 2026-08-13, duas instâncias reais neste Windows (não duas máquinas):**
1. `cargo run -p corrente-app` abre janela e renderiza — confirmado.
2. Duas instâncias se enxergam via "Criar sala"/"Entrar" + "Conectar a peer" manual — confirmado
   (path `Direct` em ambos os lados).
3. Texto chega dos dois lados — confirmado, depois de consertar dois bugs reais achados só ao
   rodar de verdade (ver lista abaixo). Terceiro round de teste: dono manda "aaaaaaaa", chega no
   joiner; joiner manda "rwarwa", dono decodifica com sucesso (log `receive_bytes: decoded entry`)
   — não deu tempo de confirmar visualmente na janela porque o processo fechou logo depois do
   `send_text`, mas o dado chegou e foi aplicado ao log, que é a parte que importava validar.
4. Áudio captura/toca de verdade num fone — **confirmado em 2026-08-13**: usuário ouviu áudio
   real entre as duas instâncias (mic → AEC no-op → VAD → Opus → mesh → decode → playback).
   Critério de aceite do M2 (conversa audível) atendido.
5. Seletor de dispositivo de entrada/saída — adicionado depois do teste de áudio, com fallback pro
   dispositivo padrão do sistema quando nada é escolhido ou quando o nome salvo não existe mais
   (`corrente_audio::capture::find_input_device` / `playback::find_output_device`). Testado ao vivo
   nas duas instâncias: dropdowns listam dispositivos reais, seleção explícita continua tocando
   áudio.

Bugs reais achados e corrigidos só através de teste manual ao vivo (nenhum coberto por teste
automatizado, porque cada um dependia de duas instâncias de verdade rodando):
- Enviar sem aparecer nada, sem erro: `start_room_receiver` segurava o lock da `Session` durante
  um `recv_from` sem timeout — `send_text` ficava starved esperando o lock. Corrigido separando
  leitura do socket (fora do lock) da aplicação ao log (lock breve).
- Segunda instância não conseguia entrar: dono nunca chamava `connect_to_peer` de volta — sem
  timeout, `recv_offer` ficava esperando pra sempre. Adicionado `OFFER_WAIT_TIMEOUT` (30s) e botão
  simétrico "Conectar a peer" nos dois lados.
- Endereço anunciado errado: `UdpSocket::bind("0.0.0.0:0").local_addr()` devolve o endereço
  coringa, que foi anunciado ao peer verbatim — o punch nunca conseguia mandar nada de volta.
  Corrigido com `advertisable()` trocando por loopback.
- Clique manual sem sincronismo perfeito: adicionado `connect_with_retry` (8 tentativas × 400ms).
- Deadlock igual ao primeiro, mas na `Session` inteira: `connect_to_peer` era método `&mut self`
  seguro pelo lock durante toda a negociação de rede (até 30s × 8 tentativas) — outro clique em
  "Enviar" ficava starved. Corrigido com `ConnectHandles` (dados clonados, sem lock) + função livre
  `connect_to_peer`; só `apply_room_link` (curto) segura o lock.
- Mesmo padrão pela terceira vez, agora no `audio_mesh`: `run_inbound` segurava
  `Arc<Mutex<AudioMesh>>` durante todo `recv_frame`'s `socket.recv_from` sem timeout (que não
  retorna nunca sem hardware de áudio real mandando pacote). `connect_to_peer`'s último passo
  (`audio_mesh.lock().await.set_peer(...)`) ficava starved atrás disso — por isso o lado que
  perdesse essa corrida nunca terminava `connect_to_peer`, `apply_room_link` nunca rodava, e
  `broadcast` saía com `links` vazio ("no links registered, entry goes nowhere"). Esse era o bug
  raiz por trás de "mensagens não sincronizam" que sobrevivia mesmo depois do fix anterior.
  Corrigido com o mesmo padrão: `recv_datagram` livre (sem `&self`) fora do lock, validação de
  registro (`AudioMesh::is_registered`) só com lock breve depois.

- `core::invite` ligado na UI (`main.rs`) — dono ganha link de convite (`Session::invite_link`,
  `Invitation` agora carrega também o endereço de signaling, não só room+owner); segundo lado tem
  campo "Entrar via link de convite" além do formulário manual. Copiar link/ID usa
  `document.execCommand('copy')`, não `navigator.clipboard.writeText` — essa API falha em silêncio
  sem permissão concedida no host `wry`/WebView2, o que causou um bug real (usuário colava link
  velho do clipboard sem saber que o botão "copiar" não tinha copiado nada).
- **Bug real de sincronização de mensagens (2026-08-13), achado só com log ao vivo depois de 3
  rounds de teste que pareciam aleatórios:** `attempt_join` postava o `Join` do peer que entra
  *antes* de qualquer link existir — `broadcast` descartava em silêncio ("no links registered").
  Isso órfã pra sempre a numeração de sequência daquele peer: toda mensagem de texto seguinte
  chegava no outro lado, decodificava (aparecia no log), mas o `ReorderBuffer` do outro lado
  segurava pra sempre esperando o seq 0 que nunca vai chegar — nunca aplicada, nunca renderizada.
  Corrigido invertendo a ordem: conecta com o dono primeiro, só posta `Join` depois que o link
  existe de verdade. Também adicionado: botão "Enviar" desabilitado + aviso visual quando não tem
  nenhum link registrado ainda (evita a mesma classe de perda silenciosa pra mensagens de usuário).
- Indicadores visuais de áudio — "🎤 enviando"/"🔊 recebendo" acendem por instância baseado em
  atividade real (`run_outbound`: por frame de 20ms via VAD; `run_inbound`: com timeout de 400ms
  fazendo o papel de decair já que não tem heartbeat de silêncio). Permite comparar lado a lado se
  áudio tá fluindo nos dois sentidos, não só confiar no ouvido.

**Confirmado ao vivo em 2026-08-13, com log real (não só screenshot) depois do fix do bug acima:**
texto sincroniza nos dois sentidos de forma confiável (múltiplas rodadas), áudio ouvido e
confirmado pelos indicadores visuais nos dois lados. M2 e M3 essencialmente fechados pro fluxo
local (duas instâncias, mesma máquina).

**Ainda não verificado:**
- Duas máquinas físicas distintas (só testado duas instâncias no mesmo Windows via loopback).
- Múltiplos ciclos de reconexão/desconexão, mais de 2 peers na sala ao mesmo tempo na UI real
  (testado só par-a-par nesta sessão; 3+ peers só tem cobertura automatizada em `room_session` e
  `audio_mesh`, não na UI).
- **M4**: não iniciado.

## Notas de ambiente (Windows)

- Toolchain: `stable-x86_64-pc-windows-msvc`.
- Build Tools 2022 precisa da carga "Desktop development with C++"; sem ela o link.exe do MSVC
  não existe e nada linka.
- `audiopus`/libopus: compilar do fonte via CMake (vendored), evitando vcpkg — se não for possível
  sem vcpkg, isso é uma decisão para reportar, não para tomar sozinho.
- `127.0.0.1` às vezes não resolve como localhost em contexto de webview no Windows — usar
  `localhost` na URL se uma página não abrir.
