# Build environment for RECA: the Rust daemon (whisper.cpp with Vulkan, ALSA)
# and the Qt Quick popup (Qt 6 + LayerShellQt).
{ pkgs ? import <nixpkgs> { } }:

pkgs.mkShell {
  nativeBuildInputs = with pkgs; [
    cmake
    ninja
    pkg-config
    git
    shaderc # glslc, for whisper.cpp's Vulkan shaders
    rustPlatform.bindgenHook # libclang for whisper-rs-sys bindgen
    qt6.wrapQtAppsHook
  ];

  buildInputs = with pkgs; [
    alsa-lib
    vulkan-headers
    vulkan-loader
    qt6.qtbase
    qt6.qtdeclarative
    qt6.qtwayland
    kdePackages.layer-shell-qt
    wayland
  ];

  # Embedded into the daemon at build time so the popup finds the Wayland
  # platform plugin and QML modules even when started outside this shell.
  RECA_QT_PLUGIN_PATH = "${pkgs.qt6.qtbase}/${pkgs.qt6.qtbase.qtPluginPrefix}:${pkgs.qt6.qtwayland}/${pkgs.qt6.qtbase.qtPluginPrefix}:${pkgs.kdePackages.layer-shell-qt}/${pkgs.qt6.qtbase.qtPluginPrefix}";
  RECA_QML_IMPORT_PATH = "${pkgs.qt6.qtdeclarative}/${pkgs.qt6.qtbase.qtQmlPrefix}:${pkgs.kdePackages.layer-shell-qt}/${pkgs.qt6.qtbase.qtQmlPrefix}";

  RECA_DEV_SHELL = "1";

  shellHook = ''
    export PATH=${pkgs.qt6.qtbase}/libexec:${pkgs.qt6.qtdeclarative}/libexec:$PATH
  '';
}
