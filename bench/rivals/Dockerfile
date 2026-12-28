FROM rust:1-bookworm AS engines
RUN cargo install oha --version 1.17.0 --locked --root /out
ADD https://github.com/Geovoyant/fast-geocode.git#dd577ee3794d091203e8afd7527b8f3106e9f14c /src/ours
RUN cd /src/ours && cargo build --release --locked --bins --all-features && cp target/release/fast-geocode /out/bin/fast-geocode
ADD https://github.com/open-geocode-rs/open-geocode.git#f579d06aff064f80c4dd60837fc4ca7fd11f491f /src/original
RUN cd /src/original && cargo build --release --locked --bins --all-features && cp target/release/open-geocode /out/bin/open-geocode

FROM mediagis/nominatim:5.3.3@sha256:168c30e20fbba0c2e8199fca7a8aa2640e8cc1a62f8b05b1958897796fdb38f1
RUN apt-get update \
  && apt-get install -y --no-install-recommends openjdk-21-jre-headless osmium-tool zstd \
  && rm -rf /var/lib/apt/lists/*
ADD https://github.com/komoot/photon/releases/download/1.3.0/photon-1.3.0.jar /opt/photon.jar
COPY --from=pelias/elasticsearch:8.19.25@sha256:e2b6ac268203acaad328f386d3cfb027e9db0302ce12a4d884d1c3c52136a09e --chown=1000:1000 /usr/share/elasticsearch /opt/elasticsearch
COPY --from=pelias/libpostal-service:master@sha256:245f72774ca9ed20fef35ffefc248f71d5bf762368359bb9999f41e5da29af8f /usr/share/libpostal /usr/share/libpostal
COPY --from=pelias/libpostal-service:master@sha256:245f72774ca9ed20fef35ffefc248f71d5bf762368359bb9999f41e5da29af8f /usr/local/lib/libpostal.so.1 /usr/local/lib/
COPY --from=pelias/libpostal-service:master@sha256:245f72774ca9ed20fef35ffefc248f71d5bf762368359bb9999f41e5da29af8f /bin/wof-libpostal-server /usr/local/bin/
COPY --from=pelias/polylines:master@sha256:9689d416dc4f56a04a4bb1eb69ec0d14e8f9c30eb742e898565f92fe1ea5497f /usr/bin/pbf /usr/local/bin/
COPY --from=pelias/polylines:master@sha256:9689d416dc4f56a04a4bb1eb69ec0d14e8f9c30eb742e898565f92fe1ea5497f /code/pelias/polylines /opt/pelias/polylines
COPY --from=pelias/schema:master@sha256:4baf74c4f6ff76c1cf75c4f0ca0407eda21214170b8352da3bbe07ffeadad563 /code/pelias/schema /opt/pelias/schema
COPY --from=pelias/whosonfirst:master@sha256:2c25febcf46c5caf7e02071aaa3aeecc0e352c49e43a49ad92000ac0fd37b98e /code/pelias/whosonfirst /opt/pelias/whosonfirst
COPY --from=pelias/openstreetmap:master@sha256:88141e7b70d3eb6e41906fe709740a19bd634d7dd1b901a635fbd7c6e7273d9a /code/pelias/openstreetmap /opt/pelias/openstreetmap
COPY --from=pelias/placeholder:master@sha256:69f687fa20ed21bca67012ef618ec9890bb33409d3b792fd1de24df116552cd4 /code/pelias/placeholder /opt/pelias/placeholder
COPY --from=pelias/pip-service:master@sha256:91bba48a0de975489e68cf848e2954ce36b0ffc67bda47bb92bb84b7ef0491c4 /code/pelias/pip-service /opt/pelias/pip-service
COPY --from=pelias/api:master@sha256:30644ea4989d90395b87bc692df56fe6f1b43f0bda721560277210a31ca7dd18 /code/pelias/api /opt/pelias/api
COPY --from=pelias/api:master@sha256:30644ea4989d90395b87bc692df56fe6f1b43f0bda721560277210a31ca7dd18 /usr/local/bin/node /usr/local/bin/node
COPY --from=pelias/pip-service:master@sha256:91bba48a0de975489e68cf848e2954ce36b0ffc67bda47bb92bb84b7ef0491c4 /usr/local/bin/node /usr/local/bin/node22
COPY --from=ghcr.io/marselnenaj/tachyon:latest@sha256:464720ba9a4d2ad1443b3a0d48816a564d5c262d03bc1e444ce8256468f5ed92 /tachyon /usr/local/bin/tachyon
COPY --from=engines /out/bin/ /usr/local/bin/
COPY --from=engines /src/ours/bench/countries/searches.json /opt/compare/
COPY compare.py pelias.json elasticsearch.yml /opt/compare/
RUN ldconfig && cp /opt/compare/elasticsearch.yml /opt/elasticsearch/config/elasticsearch.yml
ENTRYPOINT []
CMD ["python3", "-u", "/opt/compare/compare.py"]
