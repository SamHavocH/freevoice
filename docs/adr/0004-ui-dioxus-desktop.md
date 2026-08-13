# ADR 0004: Dioxus desktop (webview do sistema) para UI

## Status
Aceito

## Contexto
Precisamos de uma UI desktop nativa em Rust. Electron está descartado por trazer um runtime
Node/Chromium inteiro embutido — peso e superfície de ataque incompatíveis com um cliente P2P que
já lida com dados sensíveis (chaves, áudio). Tauri e egui também foram considerados e descartados.

## Decisão
Dioxus desktop, usando o webview do sistema operacional (WebView2 no Windows, WebKitGTK no
Linux).

## Consequências
- Sem runtime Chromium embutido — usa o webview já presente no SO, reduzindo binário e superfície.
- UI em Rust (RSX), compartilhando tipos com o resto do workspace sem serialização extra na
  fronteira UI/lógica.
- Dependência implícita: WebView2 Runtime no Windows (já vem no Windows 11; Evergreen Runtime
  necessário em versões antigas) e WebKitGTK no Linux.
- Tauri e egui ficam fora de escopo — não avaliar como alternativa a menos que Dioxus se mostre
  inviável, e nesse caso parar e reportar antes de trocar.
