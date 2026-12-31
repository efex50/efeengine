Name:           map-game
Version:        0.1.0
Release:        %{rel}
Summary:        Country strategy game on a world map of provinces, made with efeengine
License:        MIT
Requires:       hicolor-icon-theme

%define debug_package %{nil}

%description
Choose a country and lead it in real time with pause: recruit troops, declare war, occupy
provinces and make peace, against more than 200 countries played by the computer. The world map
has thousands of provinces. Turkish and English. The sources of the map data are listed in
SOURCES.md.

%install
install -Dm755 %{_sourcedir}/map-game %{buildroot}%{_bindir}/map-game
install -Dm755 %{_sourcedir}/map_game %{buildroot}%{_libexecdir}/map-game/map_game
install -d %{buildroot}%{_datadir}/map-game
cp -r %{_sourcedir}/assets %{_sourcedir}/scenes %{buildroot}%{_datadir}/map-game/
find %{buildroot}%{_datadir}/map-game -type d -exec chmod 755 {} +
find %{buildroot}%{_datadir}/map-game -type f -exec chmod 644 {} +
install -Dm644 %{_sourcedir}/map-game.desktop %{buildroot}%{_datadir}/applications/map-game.desktop
install -Dm644 %{_sourcedir}/icon.png %{buildroot}%{_datadir}/icons/hicolor/256x256/apps/map-game.png
install -Dm644 %{_sourcedir}/SOURCES.md %{buildroot}%{_docdir}/%{name}/SOURCES.md
install -Dm644 %{_sourcedir}/LICENSE %{buildroot}%{_licensedir}/%{name}/LICENSE

%files
%{_bindir}/map-game
%{_libexecdir}/map-game
%{_datadir}/map-game
%{_datadir}/applications/map-game.desktop
%{_datadir}/icons/hicolor/256x256/apps/map-game.png
%{_docdir}/%{name}/SOURCES.md
%{_licensedir}/%{name}/LICENSE
