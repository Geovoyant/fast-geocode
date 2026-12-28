import json
import math
import os
import random
import re
import shutil
import subprocess
import threading
import time
import unicodedata
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from urllib.parse import quote
from urllib.request import urlopen

HERE = Path(__file__).resolve().parent
DATA = Path(os.environ.get("DATA_DIR", "/data"))
EXTRACT = DATA / "extract.osm.pbf"
EXTRACT_URL = os.environ.get("EXTRACT_URL", "https://download.openstreetmap.fr/extracts/europe/denmark-latest.osm.pbf")
COUNTRY = os.environ.get("COUNTRY", "dk")
LANGUAGE = os.environ.get("LANGUAGE", "da")
SEARCHES = os.environ.get("SEARCHES", "Denmark")
SECONDS = int(os.environ.get("RUN_SECONDS", "15"))
ROUNDS = int(os.environ.get("ROUNDS", "2"))
SCORED = int(os.environ.get("SCORED", "1000"))
REBUILD = os.environ.get("REBUILD", "").split(",")
FLOOR_RATE = 100
VISIBLE_CPUS = sorted(os.sched_getaffinity(0))


def cpu_limit():
    try:
        quota, period = Path("/sys/fs/cgroup/cpu.max").read_text().split()
    except OSError:
        try:
            quota, period = (Path(f"/sys/fs/cgroup/cpu/cpu.cfs_{name}_us").read_text().strip() for name in ("quota", "period"))
        except OSError:
            return len(VISIBLE_CPUS)
    return len(VISIBLE_CPUS) if quota in ("max", "-1") else max(1, int(quota) // int(period))


def cpu_work():
    lines = Path("/proc/stat").read_text().splitlines()
    counts = {int(name[3:]): list(map(int, times)) for name, *times in map(str.split, lines) if re.fullmatch(r"cpu\d+", name)}
    return {cpu: sum(times) - times[3] - times[4] for cpu, times in counts.items()}


def quietest(cpus, wanted):
    if wanted >= len(cpus):
        return cpus
    before = cpu_work()
    time.sleep(5)
    after = cpu_work()
    cores, spare = {}, []
    for cpu in sorted(cpus, key=lambda cpu: after.get(cpu, 0) - before.get(cpu, 0)):
        topology = Path(f"/sys/devices/system/cpu/cpu{cpu}/topology")
        try:
            core = tuple((topology / name).read_text() for name in ("physical_package_id", "core_id"))
        except OSError:
            core = cpu
        if core in cores:
            spare.append(cpu)
        else:
            cores[core] = cpu
    return [*cores.values(), *spare][:wanted]


CPUS = quietest(VISIBLE_CPUS, int(os.environ.get("CPUS", cpu_limit())))
SPLIT = len(CPUS) >= 4
SAMPLES = int(os.environ.get("SAMPLES", "500000" if SPLIT else "20000"))
SERVE = CPUS[: len(CPUS) // 2] if SPLIT else CPUS
LOAD = CPUS[len(CPUS) // 2 :] if SPLIT else CPUS
PELIAS = Path("/opt/pelias")
IMPORTANCE_URL = "https://nominatim.org/data/wikimedia-importance.csv.gz"
QRANK_URL = "https://qrank.toolforge.org/download/qrank.csv.gz"
DATABASE = dict(host="127.0.0.1", port="5432", user="nominatim", password="comparison", database="nominatim")


def memory_limit_mib():
    for path in ("/sys/fs/cgroup/memory.max", "/sys/fs/cgroup/memory/memory.limit_in_bytes"):
        try:
            limit = int(Path(path).read_text())
        except (OSError, ValueError):
            continue
        if limit < 1 << 50:
            return limit >> 20
    return os.sysconf("SC_PAGE_SIZE") * os.sysconf("SC_PHYS_PAGES") >> 20


MEMORY = int(os.environ.get("MEMORY_MIB", memory_limit_mib()))
HEAP = min(4096, MEMORY // 2)


def report(kind, **values):
    print("RESULT " + json.dumps({"kind": kind, **values}, ensure_ascii=False), flush=True)


def processes():
    return {int(entry) for entry in os.listdir("/proc") if entry.isdigit()}


AT_START = processes()


class Memory:
    def __init__(self):
        self.before = processes()
        self.peak = self.peak_own = 0
        self.stopped = threading.Event()
        self.thread = threading.Thread(target=self.watch, daemon=True)

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, *_):
        self.stopped.set()
        self.thread.join()

    def now(self):
        private = shared = mapped = 0
        for pid in processes() - self.before:
            try:
                fields = dict(re.findall(r"^(\w+):\s+(.+)", Path(f"/proc/{pid}/status").read_text(), re.M))
                if fields["Name"] == "oha":
                    continue
                private += int(fields["RssAnon"].split()[0])
                shared = max(shared, int(fields["RssShmem"].split()[0]))
                mapped = max(mapped, int(fields["RssFile"].split()[0]))
            except (OSError, KeyError):
                continue
        own = private + shared
        return (own + mapped) // 1024, own // 1024

    def watch(self):
        while not self.stopped.wait(1):
            total, own = self.now()
            self.peak = max(self.peak, total)
            self.peak_own = max(self.peak_own, own)


def run(*args, log, env=None, cwd=None, stdout=None):
    with open(DATA / "logs" / f"{log}.log", "a") as output:
        subprocess.run([str(arg) for arg in args], check=True, stdout=stdout or output, stderr=output,
                       env={**os.environ, **(env or {})}, cwd=cwd)


def start(*args, log, env=None, cwd=None):
    with open(DATA / "logs" / f"{log}.log", "a") as output:
        return subprocess.Popen([str(arg) for arg in args], stdout=output, stderr=output, start_new_session=True,
                                env={**os.environ, **(env or {})}, cwd=cwd)


def get(url, timeout=10):
    with urlopen(url, timeout=timeout) as response:
        return json.load(response)


def wait_for(url, seconds=600):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        try:
            with urlopen(url, timeout=5):
                return
        except OSError:
            time.sleep(0.25)
    raise TimeoutError(url)


def owner(pid):
    status = Path(f"/proc/{pid}/status").read_text()
    if re.search(r"^State:\s+Z", status, re.M):
        raise ProcessLookupError(pid)
    return [re.search(rf"^{field}:\s+(\d+)", status, re.M)[1] for field in ("Uid", "Gid")]


def send(name, pid, group=False):
    try:
        user, group_id = owner(pid)
    except OSError:
        return
    subprocess.run(["setpriv", f"--reuid={user}", f"--regid={group_id}", "--clear-groups", "kill", f"-{name}", "--",
                    f"-{pid}" if group else str(pid)], stderr=subprocess.DEVNULL)


def left_running():
    found = []
    for pid in processes() - AT_START:
        try:
            owner(pid)
            found.append(pid)
        except OSError:
            continue
    return found


def stop(children):
    for child in reversed(children):
        if child.poll() is None:
            send("TERM", child.pid, group=True)
    for child in reversed(children):
        try:
            child.wait(60)
        except subprocess.TimeoutExpired:
            send("KILL", child.pid, group=True)
            child.wait(60)
    for name in ("TERM", "KILL"):
        for pid in left_running():
            send(name, pid)
        for _ in range(60):
            if not left_running():
                return
            time.sleep(1)
    raise TimeoutError("some programs did not stop")


def download(url, path):
    if not path.exists():
        part = path.with_suffix(".part")
        subprocess.run(["curl", "-fsSL", "-A", "fast-geocode-benchmark/1.0", "--retry", "8", "--retry-all-errors", "-o", part, url], check=True)
        part.rename(path)


class Ours:
    typing = True

    def __init__(self, name):
        self.name = name
        self.paths = [DATA / name]

    def build(self):
        run(self.name, "pack", "build", "--input", EXTRACT, "--pack", DATA / self.name,
            "--qrank", DATA / "qrank.csv.gz", log=self.name)
        shutil.rmtree(DATA / self.name / "admin-areas", ignore_errors=True)

    def start(self):
        child = start(self.name, "serve", "--pack", DATA / self.name, "--bind", "127.0.0.1:9001", log=self.name)
        return [child], "http://127.0.0.1:9001/readyz"

    def url(self, kind, item):
        base = "http://127.0.0.1:9001"
        if kind == "reverse":
            return f"{base}/reverse?lat={item['lat']}&lon={item['lon']}&layer=address&limit=1"
        path = "autocomplete" if kind == "typing" else "geocode"
        focus = f"&focus={item['focus']}" if item.get("focus") else ""
        return f"{base}/{path}?q={quote(item['q'], safe='')}&limit=5{focus}"

    def place(self, properties):
        address = properties.get("address") or {}
        return properties.get("name"), address.get("housenumber"), address.get("street")


class PhotonLike:
    typing = True

    def url(self, kind, item):
        base = f"http://127.0.0.1:{self.port}"
        if kind == "reverse":
            return f"{base}/reverse?lat={item['lat']}&lon={item['lon']}&limit=1&layer=house"
        focus = ""
        if item.get("focus"):
            lon, lat = item["focus"].split(",")
            focus = f"&lat={lat}&lon={lon}"
        return f"{base}/api?q={quote(item['q'], safe='')}&limit=5{focus}"

    def place(self, properties):
        return properties.get("name"), properties.get("housenumber"), properties.get("street")


class Photon(PhotonLike):
    name = "photon"
    port = 9002
    paths = [DATA / "photon"]

    def build(self):
        run("java", "-jar", "/opt/photon.jar", "import", "-import-file", DATA / "places.jsonl", "-data-dir",
            DATA / "photon", "-languages", f"en,{LANGUAGE}", "-j", len(CPUS), log=self.name)

    def start(self):
        child = start("java", f"-Xms{HEAP // 2}m", f"-Xmx{HEAP}m", "-jar", "/opt/photon.jar", "serve", "-data-dir",
                      DATA / "photon", "-listen-port", self.port, log=self.name)
        return [child], f"http://127.0.0.1:{self.port}/status"


class Tachyon(PhotonLike):
    name = "tachyon"
    port = 9003
    paths = [DATA / "tachyon"]

    def build(self):
        run("tachyon", "build", "--dump", DATA / "places.jsonl", "--out", DATA / "tachyon", "--threads", len(CPUS),
            log=self.name)

    def start(self):
        child = start("tachyon", "serve", "--data", DATA / "tachyon", "--listen", f"127.0.0.1:{self.port}",
                      log=self.name)
        return [child], f"http://127.0.0.1:{self.port}/health"


class Nominatim:
    name = "nominatim"
    typing = False
    postgres = Path("/var/lib/postgresql/16/main")
    paths = [DATA / "postgres"]

    def settings(self):
        return {
            "PBF_PATH": str(EXTRACT),
            "FREEZE": "true",
            "NOMINATIM_PASSWORD": DATABASE["password"],
            "THREADS": str(len(CPUS)),
            "GUNICORN_WORKERS": str(len(SERVE)),
            "POSTGRES_SHARED_BUFFERS": f"{min(2048, MEMORY // 4)}MB",
            "POSTGRES_MAINTENANCE_WORK_MEM": f"{min(4096, MEMORY // 8)}MB",
            "POSTGRES_AUTOVACUUM_WORK_MEM": f"{min(1024, MEMORY // 16)}MB",
            "POSTGRES_EFFECTIVE_CACHE_SIZE": f"{MEMORY * 3 // 4}MB",
            "IMPORT_WIKIPEDIA": str(DATA / "importance.csv.gz"),
        }

    def link(self):
        (DATA / "postgres").mkdir(exist_ok=True)
        if not self.postgres.is_symlink():
            shutil.rmtree(self.postgres, ignore_errors=True)
            self.postgres.symlink_to(DATA / "postgres")
        subprocess.run(["chown", "postgres:postgres", DATA / "postgres"], check=True)
        (DATA / "postgres").chmod(0o700)

    def build(self):
        self.link()
        children, ready = self.start()
        try:
            while children[0].poll() is None:
                try:
                    wait_for(ready, 5)
                    break
                except TimeoutError:
                    continue
            else:
                raise RuntimeError("Nominatim stopped while importing")
            time.sleep(5)
        finally:
            stop(children)

    def start(self):
        self.link()
        Path("/tmp/gunicorn.pid").unlink(missing_ok=True)
        child = start("/app/start.sh", log=self.name, env=self.settings())
        return [child], "http://127.0.0.1:8080/status"

    def export(self):
        children, ready = self.start()
        try:
            wait_for(ready)
            flags = [part for key, value in DATABASE.items() for part in (f"-{key}", value)]
            run("java", "-jar", "/opt/photon.jar", "dump-nominatim-db", "-export-file", DATA / "places.part",
                "-languages", f"en,{LANGUAGE}", "-j", 1, *flags, log="export")
            (DATA / "places.part").rename(DATA / "places.jsonl")
        finally:
            stop(children)

    def url(self, kind, item):
        base = "http://127.0.0.1:8080"
        if kind == "reverse":
            return (f"{base}/reverse?lat={item['lat']}&lon={item['lon']}"
                    "&format=geojson&addressdetails=1&zoom=18&layer=address")
        return f"{base}/search?q={quote(item['q'], safe='')}&limit=5&format=geojson&addressdetails=1"

    def place(self, properties):
        address = properties.get("address") or {}
        return properties.get("name"), address.get("house_number"), address.get("road")


class Pelias:
    name = "pelias"
    typing = True
    paths = [DATA / "elasticsearch", DATA / "pelias" / "placeholder", DATA / "pelias" / "whosonfirst"]
    config = DATA / "pelias.json"

    def env(self, **extra):
        return {"PELIAS_CONFIG": str(self.config), "PLACEHOLDER_DATA": str(DATA / "pelias" / "placeholder"),
                "WOF_DIR": str(DATA / "pelias" / "whosonfirst" / "sqlite"), **extra}

    def elasticsearch(self):
        (DATA / "elasticsearch").mkdir(exist_ok=True)
        subprocess.run(["chown", "-R", "1000:1000", DATA / "elasticsearch", "/opt/elasticsearch/logs"], check=True)
        child = start("setpriv", "--reuid=1000", "--regid=1000", "--clear-groups", "/opt/elasticsearch/bin/elasticsearch",
                      f"-Epath.data={DATA}/elasticsearch", log="elasticsearch",
                      env={"ES_JAVA_OPTS": f"-Xms{HEAP}m -Xmx{HEAP}m", "ES_JAVA_HOME": "/opt/elasticsearch/jdk",
                           "HOME": "/tmp"})
        wait_for("http://127.0.0.1:9200/_cluster/health?wait_for_status=yellow&timeout=5s")
        return child

    def step(self, name, *args, node="node", stdout=None, **extra):
        run(node, "--max_old_space_size=8000", *args, log=self.name, env=self.env(**extra), cwd=PELIAS / name,
            stdout=stdout)

    def build(self):
        folder = DATA / "pelias"
        for name in ("openstreetmap", "polylines", "placeholder", "whosonfirst"):
            (folder / name).mkdir(parents=True, exist_ok=True)
        settings = (HERE / "pelias.json").read_text().replace("DATA", str(folder)).replace("COUNTRY", COUNTRY.upper())
        self.config.write_text(settings)
        link = folder / "openstreetmap" / "extract.osm.pbf"
        link.unlink(missing_ok=True)
        link.symlink_to(EXTRACT)
        with open(folder / "polylines" / "extract.0sv", "w") as output:
            run("pbf", "streets", EXTRACT, log=self.name, stdout=output)
        search = self.elasticsearch()
        try:
            self.step("schema", "scripts/create_index.js")
            self.step("whosonfirst", "utils/download_sqlite_all.js")
            with open(folder / "placeholder" / "wof.extract", "w") as output:
                self.step("placeholder", "cmd/wof_extract_sqlite.js", stdout=output)
            with open(folder / "placeholder" / "wof.extract") as extract, open(DATA / "logs" / "pelias.log", "a") as log:
                subprocess.run(["node", "cmd/load.js"], check=True, stdin=extract, stdout=log, stderr=log,
                               cwd=PELIAS / "placeholder", env={**os.environ, **self.env()})
            (folder / "placeholder" / "wof.extract").unlink()
            self.step("whosonfirst", "import.js")
            self.step("openstreetmap", "index.js")
            self.step("polylines", "bin/cli.js", "--config", "--db")
            for action in ("_refresh", "_forcemerge?max_num_segments=1", "_flush"):
                subprocess.run(["curl", "-fsS", "-o", "/dev/null", "-XPOST", f"http://127.0.0.1:9200/pelias/{action}"],
                               check=True)
        finally:
            stop([search])

    def start(self):
        children = [self.elasticsearch()]
        try:
            children += [
                start("wof-libpostal-server", "-host", "127.0.0.1", "-port", "4400", log="libpostal"),
                start("node", "server/http.js", log="placeholder", env=self.env(PORT="4100", HOST="127.0.0.1"),
                      cwd=PELIAS / "placeholder"),
                start("node22", "index.js", log="pip", env=self.env(PORT="4200", HOST="127.0.0.1"),
                      cwd=PELIAS / "pip-service"),
                start("node", "index.js", log="api", env=self.env(PORT="4000", HOST="127.0.0.1", CPUS=str(len(SERVE))),
                      cwd=PELIAS / "api"),
            ]
            for url in ("http://127.0.0.1:4400/parse?address=test", "http://127.0.0.1:4100/parser/search?text=test",
                        "http://127.0.0.1:4200/12/55"):
                wait_for(url)
        except BaseException:
            stop(children)
            raise
        return children, "http://127.0.0.1:4000/v1/search?text=test"

    def url(self, kind, item):
        base = "http://127.0.0.1:4000/v1"
        if kind == "reverse":
            return f"{base}/reverse?point.lat={item['lat']}&point.lon={item['lon']}&layers=address&size=1"
        focus = ""
        if item.get("focus"):
            lon, lat = item["focus"].split(",")
            focus = f"&focus.point.lat={lat}&focus.point.lon={lon}"
        path = "autocomplete" if kind == "typing" else "search"
        return f"{base}/{path}?text={quote(item['q'], safe='')}&size=5{focus}"

    def place(self, properties):
        return properties.get("name"), properties.get("housenumber"), properties.get("street")


NOMINATIM = Nominatim()
ENGINES = [Ours("fast-geocode"), Ours("open-geocode"), NOMINATIM, Photon(), Tachyon(), Pelias()]


def folded(text):
    plain = unicodedata.normalize("NFKC", text or "").casefold()
    return " ".join(re.findall(r"\w+", plain))


def distance_km(a, b):
    lat_a, lat_b = math.radians(a[1]), math.radians(b[1])
    half_lat, half_lon = (lat_b - lat_a) / 2, math.radians(b[0] - a[0]) / 2
    return 12742 * math.asin(math.sqrt(math.sin(half_lat) ** 2 + math.cos(lat_a) * math.cos(lat_b) * math.sin(half_lon) ** 2))


def misspell(text, rng):
    letters = [i for i in range(1, len(text) - 1) if text[i].isalpha() and text[i + 1].isalpha()]
    if len(letters) < 4:
        return None
    i = rng.choice(letters)
    if rng.random() < 0.5:
        return text[:i] + text[i + 1 :]
    return text[:i] + text[i + 1] + text[i] + text[i + 2 :]


def sample_addresses():
    path = DATA / f"addresses-{SAMPLES}.json"
    if path.exists():
        return json.loads(path.read_text())
    filtered = DATA / "addresses.osm.pbf"
    subprocess.run(["osmium", "tags-filter", "-O", "-o", filtered, EXTRACT, "n/addr:housenumber"], check=True)
    rng = random.Random(42)
    kept, seen = [], 0
    with subprocess.Popen(["osmium", "export", "--geometry-types=point", "-f", "geojsonseq", "-x", "print_record_separator=false",
                           filtered], stdout=subprocess.PIPE, text=True) as lines:
        for line in lines.stdout:
            feature = json.loads(line)
            tags = feature["properties"]
            street, number, city = (tags.get(f"addr:{key}") for key in ("street", "housenumber", "city"))
            if not (street and number and city):
                continue
            seen += 1
            lon, lat = feature["geometry"]["coordinates"]
            item = dict(street=street, number=number, city=city, postcode=tags.get("addr:postcode", ""), lon=lon, lat=lat)
            if len(kept) < SAMPLES:
                kept.append(item)
            elif (slot := rng.randrange(seen)) < SAMPLES:
                kept[slot] = item
    filtered.unlink()
    rng.shuffle(kept)
    path.write_text(json.dumps(kept, ensure_ascii=False))
    report("sample", complete_addresses=seen, kept=len(kept))
    return kept


def questions():
    rng = random.Random(7)
    address, typing, reverse, typo, begun = [], [], [], [], set()
    for item in sample_addresses():
        text = f"{item['street']} {item['number']}, {item['postcode']} {item['city']}".replace(",  ", ", ")
        known = {**item, "house": True, "withinKm": 0.1}
        address.append({**known, "q": text})
        typed = f"{item['street']} {item['number']} {item['city']}"
        typed = typed[: rng.randrange(3, len(typed) + 1)].strip()
        if typed not in begun:
            begun.add(typed)
            typing.append({**known, "q": typed})
        reverse.append(known)
        if len(typo) < SCORED and (wrong := misspell(item["street"], rng)):
            typo.append({**known, "q": text.replace(item["street"], wrong, 1)})
    report("searches", address=len(address), typing=len(typing), reverse=len(reverse))
    known = [{**item, "kind": "typing" if item["path"] == "autocomplete" else "address"}
             for item in json.loads((HERE / "searches.json").read_text()) if item["group"].startswith(SEARCHES)]
    return {"address": address, "typing": typing, "reverse": reverse}, {
        "address": address[:SCORED], "typo": typo, "reverse": reverse[:SCORED], "known": known}


def matches(engine, item, feature):
    lon, lat = feature["geometry"]["coordinates"][:2]
    name, number, street = engine.place(feature["properties"])
    close = distance_km((item["lon"], item["lat"]), (lon, lat)) <= item["withinKm"]
    if item.get("house"):
        if not close or number is None:
            return False
        return "number" not in item or (folded(number) == folded(item["number"]) and folded(street) == folded(item["street"]))
    return close and any(folded(known) == folded(name) for known in item["names"])


def score(engine, asked):
    def ask(pair):
        kind, item = pair
        try:
            found = get(engine.url(kind, item)).get("features") or []
        except (OSError, ValueError):
            return None
        return next((rank for rank, feature in enumerate(found) if matches(engine, item, feature)), -1)

    for name, items in asked.items():
        pairs = [(item.get("kind", "reverse" if name == "reverse" else "address"), item) for item in items]
        if not engine.typing:
            pairs = [pair for pair in pairs if pair[0] != "typing"]
        if not pairs:
            continue
        with ThreadPoolExecutor(4) as pool:
            ranks = list(pool.map(ask, pairs))
        report("accuracy", engine=engine.name, set=name, asked=len(pairs), first=ranks.count(0),
               top_five=sum(rank is not None and rank >= 0 for rank in ranks), failed=ranks.count(None))
        missed = [pair for pair, rank in zip(pairs, ranks) if rank == -1][:5]
        for kind, item in missed:
            found = get(engine.url(kind, item)).get("features") or [{}]
            report("missed", engine=engine.name, set=name, item=item, answered=found[0].get("properties"))


def load(engine, kind, connections, seconds, rate=None):
    urls = DATA / "urls" / f"{engine.name}-{kind}.txt"
    args = ["taskset", "-c", ",".join(map(str, LOAD)), "oha", "--no-tui", "--output-format", "json", "--disable-compression",
            "--urls-from-file", urls, "-z", f"{seconds}s", "-c", str(connections), "-t", "10s", "-w"]
    if rate:
        args += ["-q", str(rate), "--latency-correction"]
    result = json.loads(subprocess.run(args, check=True, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL).stdout)
    ok = result["statusCodeDistribution"].get("200", 0)
    failed = sum(result["statusCodeDistribution"].values()) - ok + sum(result["errorDistribution"].values())
    times = result["latencyPercentiles"]
    return dict(connections=connections, per_second=round(ok / result["summary"]["total"], 1), ok=ok, failed=failed,
                **{f"{key}_ms": round(times[key] * 1000, 2) if times.get(key) is not None else None
                   for key in ("p50", "p95", "p99")})


def measure(engine, asked, scored, turn):
    kinds = [kind for kind in asked if kind != "typing" or engine.typing]
    for kind in kinds:
        lines = (engine.url(kind, item) for item in asked[kind])
        (DATA / "urls" / f"{engine.name}-{kind}.txt").write_text("\n".join(lines) + "\n")
    os.sched_setaffinity(0, SERVE)
    with Memory() as memory:
        began = time.monotonic()
        children, ready = engine.start()
        try:
            wait_for(ready)
            report("start", engine=engine.name, round=turn, seconds=round(time.monotonic() - began, 1))
            for kind in kinds:
                load(engine, kind, 16, SECONDS)
            for kind in kinds:
                if SPLIT:
                    for connections in (1, 16, 64):
                        report("speed", engine=engine.name, round=turn, search=kind, cpus=len(SERVE), memory_mib=MEMORY,
                               **load(engine, kind, connections, SECONDS))
                report("floor", engine=engine.name, round=turn, search=kind, cpus=len(SERVE), memory_mib=MEMORY,
                       rate=FLOOR_RATE, **load(engine, kind, 64, SECONDS, FLOOR_RATE))
            total, own = memory.now()
            report("memory", engine=engine.name, round=turn, with_files_mib=total, own_mib=own, peak_mib=memory.peak)
            if turn == 1 and SPLIT:
                score(engine, scored)
        finally:
            stop(children)
            os.sched_setaffinity(0, CPUS)


def size_mib(path):
    return int(subprocess.run(["du", "-sm", path], check=True, capture_output=True, text=True).stdout.split()[0])


def build(engine):
    marker = DATA / f"{engine.name}.built"
    if marker.exists() and engine.name not in REBUILD:
        return
    marker.unlink(missing_ok=True)
    if engine.name in ("photon", "tachyon") and not (DATA / "places.jsonl").exists():
        began = time.monotonic()
        NOMINATIM.export()
        with open(DATA / "places.jsonl", "rb") as lines:
            places = sum(b'"type":"Place"' in line[:40] for line in lines)
        report("export", seconds=round(time.monotonic() - began), places=places, mib=size_mib(DATA / "places.jsonl"))
    for path in engine.paths:
        shutil.rmtree(path, ignore_errors=True)
    print(f"Building {engine.name}", flush=True)
    began = time.monotonic()
    with Memory() as memory:
        engine.build()
    report("build", engine=engine.name, seconds=round(time.monotonic() - began), peak_mib=memory.peak,
           peak_own_mib=memory.peak_own, disk_mib=sum(size_mib(path) for path in engine.paths), cpus=len(CPUS), memory_mib=MEMORY)
    marker.touch()


def attempt(what, engine, action):
    try:
        action()
        return True
    except Exception as error:
        report("problem", engine=engine.name, during=what, error=f"{type(error).__name__}: {error}")
        for log in sorted((DATA / "logs").glob("*.log"), key=lambda path: path.stat().st_mtime)[-2:]:
            print(f"--- {log.name}\n{log.read_text(errors='replace')[-1500:]}", flush=True)
        return False


def main():
    if not Path("/app/start.sh").exists():
        raise SystemExit("run this in its container: it stops every program started after it")
    for name in ("logs", "urls"):
        (DATA / name).mkdir(parents=True, exist_ok=True)
    os.sched_setaffinity(0, CPUS)
    report("machine", cpus=len(CPUS), visible_cpus=len(VISIBLE_CPUS), serving=len(SERVE), memory_mib=MEMORY, heap_mib=HEAP, extract=EXTRACT_URL,
           model=next((line.split(":")[1].strip() for line in open("/proc/cpuinfo") if line.startswith("model name")), ""))
    download(EXTRACT_URL, EXTRACT)
    download(QRANK_URL, DATA / "qrank.csv.gz")
    download(IMPORTANCE_URL, DATA / "importance.csv.gz")
    data = subprocess.run(["osmium", "fileinfo", "-g", "header.option.osmosis_replication_timestamp", EXTRACT],
                          capture_output=True, text=True).stdout.strip()
    report("extract", data_until=data, mib=size_mib(EXTRACT), chosen_cpus=CPUS)
    asked, scored = questions()
    only = [name for name in os.environ.get("ENGINES", "").split(",") if name]
    engines = [engine for engine in ENGINES if not only or engine.name in only]
    ready = [engine for engine in engines if attempt("build", engine, lambda: build(engine))]
    for turn in range(1, ROUNDS + 1):
        for engine in ready if turn % 2 else ready[::-1]:
            attempt("measure", engine, lambda: measure(engine, asked, scored, turn))
    report("done")


if __name__ == "__main__":
    main()
    while os.environ.get("STAY"):
        time.sleep(3600)
