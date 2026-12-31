Name:           adana-1-6
Version:        0.1.0
Release:        %{rel}
Summary:        Classic Counter-Strike 1.6 inspired 3D tactical FPS on efeengine
License:        MIT AND Apache-2.0
Requires:       hicolor-icon-theme
AutoReqProv:    yes

%define debug_package %{nil}

%description
Adana 1.6 is a retro 3D tactical FPS inspired by Counter-Strike 1.6, built on efeengine.
Includes de_dust2 and cs_assault maps with normal-mapped PBR materials, Defuse (C4) and
Deathmatch modes, tactical bots for offline and multiplayer play, classic Buy Menu & economy,
custom WGSL shaders (AWP scope, flashbang, depth fog, contact AO), and the dedicated headless
WebSocket server (adana-1-6-server).

%install
install -Dm755 %{_sourcedir}/adana_1_6 %{buildroot}%{_bindir}/adana-1-6
install -Dm755 %{_sourcedir}/adana_1_6_server %{buildroot}%{_bindir}/adana-1-6-server
install -Dm644 %{_sourcedir}/adana-1-6.desktop %{buildroot}%{_datadir}/applications/adana-1-6.desktop
install -Dm644 %{_sourcedir}/icon.png %{buildroot}%{_datadir}/icons/hicolor/512x512/apps/adana-1-6.png
install -Dm644 %{_sourcedir}/README.md %{buildroot}%{_docdir}/%{name}/README.md
install -Dm644 %{_sourcedir}/LICENSE %{buildroot}%{_licensedir}/%{name}/LICENSE

%files
%{_bindir}/adana-1-6
%{_bindir}/adana-1-6-server
%{_datadir}/applications/adana-1-6.desktop
%{_datadir}/icons/hicolor/512x512/apps/adana-1-6.png
%{_docdir}/%{name}/README.md
%{_licensedir}/%{name}/LICENSE
