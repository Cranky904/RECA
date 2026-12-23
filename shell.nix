# Build environment for RECA: the Rust daemon (whisper.cpp with Vulkan, ALSA),
# the Rune GPU popup (Wayland + Vulkan) and the floating panels (Qt
# WebEngine). Music uses FluidSynth with the GeneralUser GS soundfont.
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
    patchelf
  ];

  buildInputs = with pkgs; [
    alsa-lib
    vulkan-headers
    vulkan-loader
    libxkbcommon
    qt6.qtbase
    qt6.qtdeclarative
    qt6.qtwayland
    qt6.qtwebengine
    wayland
  ];

  # Embedded into the daemon at build time so `reca-panel` finds the Wayland
  # platform plugin and QML modules even when started outside this shell.
  RECA_QT_PLUGIN_PATH = "${pkgs.qt6.qtbase}/${pkgs.qt6.qtbase.qtPluginPrefix}:${pkgs.qt6.qtwayland}/${pkgs.qt6.qtbase.qtPluginPrefix}";
  RECA_QML_IMPORT_PATH = "${pkgs.qt6.qtdeclarative}/${pkgs.qt6.qtbase.qtQmlPrefix}:${pkgs.qt6.qtwebengine}/${pkgs.qt6.qtbase.qtQmlPrefix}";

  # QtWebEngine's helper process and data live in its own package.
  RECA_WEBENGINE_PROCESS = "${pkgs.qt6.qtwebengine}/libexec/QtWebEngineProcess";
  RECA_WEBENGINE_RESOURCES = "${pkgs.qt6.qtwebengine}/resources";
  RECA_WEBENGINE_LOCALES = "${pkgs.qt6.qtwebengine}/qtwebengine_locales";

  # Runtime libraries that Rune's `reca-popup` loads via dlopen outside nix-shell.
  RECA_POPUP_LD_LIBRARY_PATH = "${pkgs.wayland}/lib:${pkgs.libxkbcommon}/lib:${pkgs.vulkan-loader}/lib:${pkgs.fontconfig.lib}/lib:${pkgs.icu}/lib:/run/opengl-driver/lib";

  # Music: FluidSynth renders General MIDI with this soundfont.
  RECA_FLUIDSYNTH = "${pkgs.fluidsynth}/bin/fluidsynth";
  RECA_SOUNDFONT = "${pkgs.soundfont-generaluser-gs}/share/soundfonts/GeneralUser-GS.sf2";

  # Decodes Discord voice messages.
  RECA_FFMPEG = "${pkgs.ffmpeg-headless}/bin/ffmpeg";

  # Nix builds whisper.cpp for the oldest x86-64 CPUs, which makes the parts
  # that run on the CPU (trimming silence) many times slower. These need a CPU
  # from about 2013 or later.
  ${if pkgs.stdenv.hostPlatform.isx86_64 then "GGML_AVX" else null} = "ON";
  ${if pkgs.stdenv.hostPlatform.isx86_64 then "GGML_AVX2" else null} = "ON";
  ${if pkgs.stdenv.hostPlatform.isx86_64 then "GGML_FMA" else null} = "ON";
  ${if pkgs.stdenv.hostPlatform.isx86_64 then "GGML_F16C" else null} = "ON";

  RECA_DEV_SHELL = "1";

  shellHook = ''
    export PATH=${pkgs.qt6.qtbase}/libexec:${pkgs.qt6.qtdeclarative}/libexec:$PATH
  '';
}
