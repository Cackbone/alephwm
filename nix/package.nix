{
  lib,
  rustPlatform,
  pkg-config,
  libdisplay-info,
  libgbm,
  libglvnd,
  libinput,
  libxkbcommon,
  seatd,
  systemdLibs,
  wayland,
}:

let
  manifest = (lib.importTOML ../Cargo.toml).workspace.package;
in
rustPlatform.buildRustPackage {
  pname = "alephwm";
  inherit (manifest) version;

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../crates
      ../resources
      ../examples
      ../README.md
      ../LICENSE
    ];
  };

  cargoLock = {
    lockFile = ../Cargo.lock;
    # Smithay comes from its git repository, at the commit Cargo.lock names
    allowBuiltinFetchGit = true;
  };

  cargoBuildFlags = [
    "--package"
    "alephwm"
  ];
  cargoTestFlags = [ "--workspace" ];

  nativeBuildInputs = [ pkg-config ];

  buildInputs = [
    libdisplay-info
    libgbm
    libinput
    libxkbcommon
    seatd
    systemdLibs
  ];

  postInstall = ''
    install -Dm755 resources/alephwm-session $out/bin/alephwm-session
    substituteInPlace $out/bin/alephwm-session \
      --replace-fail 'exec alephwm --session' "exec $out/bin/alephwm --session"
    install -Dm644 resources/alephwm.desktop $out/share/wayland-sessions/alephwm.desktop
    substituteInPlace $out/share/wayland-sessions/alephwm.desktop \
      --replace-fail 'Exec=alephwm-session' "Exec=$out/bin/alephwm-session"
    install -Dm644 resources/alephwm-portals.conf $out/share/xdg-desktop-portal/alephwm-portals.conf
    install -Dm755 resources/share-chooser.sh $out/share/alephwm/share-chooser.sh
    install -Dm644 examples/*.toml -t $out/share/doc/alephwm/examples
  '';

  # loaded at run time rather than linked: EGL, and Wayland to run in a window of another
  # session
  postFixup = ''
    patchelf --add-rpath ${
      lib.makeLibraryPath [
        libglvnd
        libxkbcommon
        wayland
      ]
    } $out/bin/alephwm
  '';

  passthru.providedSessions = [ "alephwm" ];

  meta = {
    description = "Wayland compositor where every screen is an infinite, zoomable canvas, driven with i3-style keys";
    homepage = "https://github.com/Cackbone/alephwm";
    license = lib.licenses.gpl3Plus;
    mainProgram = "alephwm";
    platforms = lib.platforms.linux;
  };
}
