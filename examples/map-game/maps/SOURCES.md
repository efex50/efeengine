# Map sources

## Natural Earth Admin 1

- Dataset: Natural Earth "Admin 1 - States, Provinces" 1:10m
- Repository: https://github.com/nvkelso/natural-earth-vector
- Pinned commit: `ca96624a56bd078437bca8184e78163e5039ad19`
- File: `geojson/ne_10m_admin_1_states_provinces.geojson` (4,596 features, ~40 MB)
- SHA-256: `22d0e3ad85eb3e27f17cabf8ba2d50e554fbc27a87796ff891d958185da62fb5`
- Download script: `maps/fetch.sh` (writes into `target/map-src/`, not committed)
- License: Public domain ("Made with Natural Earth. Free vector and raster map data @ naturalearthdata.com."). See https://www.naturalearthdata.com/about/terms-of-use/.

## geoBoundaries gbOpen ADM2 (simplified)

Pinned list: `maps/adm2.toml` (25 countries, fetched by `maps/fetch.sh` into `target/map-src/adm2/`, not committed). Only open licences permitting redistribution without ShareAlike/ODbL/Direct Permission are used:

| ISO3 | Units | Year | Licence | Source | SHA-256 |
|---|---:|---:|---|---|---|
| `AGO` | 157 | 2006 | Public Domain | geoBoundaries, Wikimedia Commons | `c0cdb882e2fb9412dddbe74291ad55a7d060af7214455b464fdb2864d0109798` |
| `ARG` | 525 | 2020 | Creative Commons Attribution 3.0 Intergovernmental Organisations (CC BY 3.0 IGO) | Instituto Geografico Nacional and UNHCR, OCHA ROLAC | `b46f5ca16e05290d4014b74f95bed1aa6116de87ac66fd2da2d5d6edb52e880d` |
| `AUS` | 547 | 2022 | Creative Commons Attribution 4.0 International (CC BY 4.0) | Australian Bureau of Statistics | `04080958799c44af94945789db98f181b2e0911f2f1e5486de7d4efa4e14949a` |
| `BOL` | 110 | 2015 | Public Domain | GeoBolivia, Derived from ADM3 layer | `143b23f9d15ae3699bbfb43a58fa9762b41808510609e3cb5d222d4cb3d5040b` |
| `BRA` | 5570 | 2020 | Creative Commons Attribution 3.0 Intergovernmental Organisations (CC BY 3.0 IGO) | Instituto Brasileiro de Geografia e Estatística (IBGE), OCHA ROLAC | `b07128fc50c635a60b2c6bef90be3d4604e846990f0b4863ebb7c337fc2478cf` |
| `CAN` | 76 | 2022 | Open Government Canada 2.0 | Statistics Canada (StatCan) | `6f805a88e478ba7574db8bfb516dfd3750eec2a1db1b30648c7988391a742046` |
| `CHN` | 2391 | 2017 | Open Data Commons Public Domain Dedication and License (PDDL) v1.0 | National Administration of Surveying, Mapping and Geoinformation of China, Revolutionary GIS | `56b2874b0a96ba76c75ca16699a6c9b2e40d5e4decb3971fcfa3604236a6cee5` |
| `CMR` | 60 | 2016 | Creative Commons Attribution 4.0 International (CC BY 4.0) | Open Africa | `94ad2cf4b430592f7af721a5f40885cfb46f5321be55d151a5905125c0229d0e` |
| `COD` | 189 | 2019 | Creative Commons Attribution 3.0 Intergovernmental Organisations (CC BY 3.0 IGO) | Referenciel Géographique Commun, OCHA DR Congo | `6e20f8e24c3b5ccccb29ccde3f32da0e589c5fdb4eac44006cd01a415e7b15c3` |
| `DEU` | 38 | 2021 | Data license Germany - Attribution - Version 2.0 | Federal Agency for Cartography and Geodesy | `ead6fcd5b995cf7917fd974ee203b915d1670b4430492d20e2caf81cb30e1011` |
| `IDN` | 519 | 2020 | Creative Commons Attribution 3.0 Intergovernmental Organisations (CC BY 3.0 IGO) | Badan Pusat Statistik (BPS - Statistics Indonesia), World Food Programme, OCHA ROAP | `92607bbb231d3632fc55ab677d33fdd7f4e49fde1a11042f4ee625a848762717` |
| `KEN` | 290 | 2020 | Creative Commons Attribution 3.0 Intergovernmental Organisations (CC BY 3.0 IGO) | IEBC, OCHA ROSEA | `dc7991cac3a8e0c5647f6dedaf89183ae047253df4079515c7deff8077bbc52f` |
| `MEX` | 2457 | 2012 | Creative Commons Attribution 4.0 (CC BY 4.0) | World Bank | `9972ead8a63a67032e2484007a6286a5ccca0df6e4883b822c08cc25e12b4c71` |
| `MLI` | 50 | 2017 | Creative Commons Attribution 4.0 International (CC BY 4.0) | DNCT - Direction Nationale des Colelctivités Territorielles, DNP - Direction Nationale de la Population, United Nations Office for the Coordination of Humanitarian Affairs, Mali | `58135f8ff39a2cc049f264b810d3db9fc1bc328f251cd3344695ea04356a8864` |
| `MMR` | 71 | 2019 | Creative Commons Attribution 4.0 (CC BY 4.0) | Myanmar Analytics Project, USAID/Burma | `eb81e6885a72841760ecb45f8d99204c54563f2fafd368b1b06482dffa609589` |
| `MOZ` | 159 | 2019 | Creative Commons Attribution 3.0 Intergovernmental Organisations (CC BY 3.0 IGO) | Mozambique INE (Instituto Nacional de Estatistica), OCHA ROSEA | `fa0dc90945a6e846a17312ea03c04ffbc2c739c93fdd0f34a474c0019f0076e3` |
| `MYS` | 159 | 2020 | Creative Commons Attribution 3.0 License | geoBoundaries, citypopulation.de | `fba4e24c997582ab1ccf5a45df3d2004519c83a5d4c77ef7af27e6e86749d365` |
| `NER` | 67 | 2018 | Creative Commons Attribution 3.0 License | geoBoundaries, City Population | `7badb8d56edc461f88e72f3c969df72ada6c95c0731c7c1fef7632667a46f008` |
| `PAK` | 126 | 2019 | Public Domain | Wikipedia | `053954ca2cbe8677b858b274af538e65e5baadf326779b8df59bcceed64e8084` |
| `PNG` | 87 | 2019 | Creative Commons Attribution 3.0 Intergovernmental Organisations (CC BY 3.0 IGO) | OCHA ROAP, Papua New Guinea National Statistics Office | `aa43848ad206fb0bade4b337ea6efde55fe16433539df9b3cf1bc5e25990d7b3` |
| `SDN` | 189 | 2020 | Creative Commons Attribution 3.0 Intergovernmental Organisations (CC BY 3.0 IGO) | OCHA ROSEA, Information Management Working Group | `4da62f11472a1f646db1ec503803f01c9ff1550a06c6f17cb9f113383ea39da2` |
| `USA` | 3233 | 2018 | Public Domain | United States Census Bureau, MAF/TIGER Database | `42bc68fbba809131d3ed4835a6ee649cfa895cc394ae0ed6b0b8df73c45d559c` |
| `UZB` | 193 | 2020 | Creative Commons Attribution 3.0 Intergovernmental Organisations (CC BY 3.0 IGO) | OCHA ROCCA | `da51e7a4f902cfd6fa60896e2ccba6903bb8829e7d32df30213aed1be71bdbeb` |
| `ZAF` | 52 | 2020 | Creative Commons Attribution 3.0 Intergovernmental Organisations (CC BY 3.0 IGO) | OCHA ROSEA, South African Municipal Demarcation Board | `68b6a125a60fe052597332450ac17623e828514809021e48d5281fa30e7ac6f1` |
| `ZMB` | 116 | 2020 | Creative Commons Attribution 4.0 (CC BY 4.0) | GRID3, Office of the Surveyor General | `01cb766a6e1ac7f09af08f9abde8d9abb88c7d17b686c9903fcf60b8865d0cba` |

Germany attribution (Data licence Germany - attribution - version 2.0): © GeoBasis-DE / BKG (2021), Federal Agency for Cartography and Geodesy, via geoBoundaries gbOpen DEU ADM2.

Canada attribution (Open Government Licence – Canada 2.0): Contains information licensed under the Open Government Licence – Canada (Statistics Canada, 2022), via geoBoundaries gbOpen CAN ADM2.

All other countries above are redistributed via geoBoundaries (https://www.geoboundaries.org/) under the licences listed per row.
