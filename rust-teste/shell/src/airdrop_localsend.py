"""LocalSend v2 HTTPS worker for WacOS. The parent owns presentation and consent."""

import argparse
import contextlib
import datetime as dt
import hashlib
import hmac
import http.client
import ipaddress
import json
import mimetypes
import os
from pathlib import Path
import re
import secrets
import shutil
import socket
import ssl
import sys
import tempfile
import threading
import time
from dataclasses import dataclass, field
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlencode, urlsplit


PORT = 53317
GROUP = "224.0.0.167"
API = "/api/localsend/v2/"
MAX_JSON = 256 * 1024
MAX_FILES = 64
MAX_BYTES = 128 << 30
CHUNK = 256 * 1024
TTL = 90
PRINT_LOCK = threading.Lock()


def emit(event, **fields):
    with PRINT_LOCK:
        print(json.dumps({"event": event, **fields}), flush=True)


def json_bytes(obj):
    return json.dumps(obj, ensure_ascii=False, separators=(",", ":")).encode()


def label(value, fallback):
    if not isinstance(value, str):
        return fallback
    return "".join(ch for ch in value[:100] if ch.isprintable()).strip() or fallback


def filename(value):
    name = re.sub(r'[<>:"/\\|?*\x00-\x1f\x7f]', "_", label(value, "file"))
    name = name.strip(" .") or "file"
    stem = name.split(".", 1)[0].rstrip(" ").upper()
    if re.fullmatch(r"CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|(?:COM|LPT)[0-9¹²³]", stem):
        name = "_" + name
    return name


def digest(value):
    if isinstance(value, str) and re.fullmatch(r"[\da-fA-F]{64}", value, flags=re.ASCII):
        return value.upper()
    return ""


def identity(root):
    from cryptography import x509
    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.hazmat.primitives.asymmetric import rsa

    root.mkdir(mode=0o700, parents=True, exist_ok=True)
    pem = root / "identity.pem"
    if not pem.exists():
        key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
        subject = x509.Name([x509.NameAttribute(x509.NameOID.COMMON_NAME, "WacOS LocalSend")])
        now = dt.datetime.now(dt.timezone.utc)
        cert = (x509.CertificateBuilder().subject_name(subject).issuer_name(subject)
                .public_key(key.public_key()).serial_number(x509.random_serial_number())
                .not_valid_before(now - dt.timedelta(days=1))
                .not_valid_after(now + dt.timedelta(days=3650)).sign(key, hashes.SHA256()))
        with tempfile.NamedTemporaryFile(mode="wb", dir=root, delete=False) as output:
            staged = Path(output.name)
            output.write(cert.public_bytes(serialization.Encoding.PEM))
            output.write(key.private_bytes(serialization.Encoding.PEM,
                                           serialization.PrivateFormat.PKCS8,
                                           serialization.NoEncryption()))
        try:
            if os.name == "nt":
                staged.rename(pem)  # Windows rename does not replace a racing identity.
            else:
                os.link(staged, pem)
        except FileExistsError:
            pass
        finally:
            staged.unlink(missing_ok=True)
    cert = x509.load_pem_x509_certificate(pem.read_bytes())
    return pem, cert.fingerprint(hashes.SHA256()).hex().upper()


def interfaces(addresses):
    import ifaddr

    requested = {str(ipaddress.IPv4Address(item)) for item in addresses}
    return {item.ip: ipaddress.IPv4Network((item.ip, item.network_prefix), strict=False)
            for adapter in ifaddr.get_adapters() for item in adapter.ips
            if item.is_IPv4 and item.ip in requested}


@dataclass
class OfferFile:
    name: str
    size: int
    sha256: str
    token: str = field(default_factory=lambda: secrets.token_hex(16))
    staged: Path | None = None
    connection: socket.socket | None = None


@dataclass
class Offer:
    peer_ip: str
    files: dict
    id: str = field(default_factory=lambda: secrets.token_hex(16))
    choice: threading.Event = field(default_factory=threading.Event)
    accept: bool = False
    cancelled: bool = False
    done: int = 0
    touched: float = field(default_factory=time.monotonic)
    staging: tempfile.TemporaryDirectory | None = None

    @property
    def total(self):
        return sum(item.size for item in self.files.values())


@dataclass
class Job:
    cancel: threading.Event = field(default_factory=threading.Event)
    connection: http.client.HTTPSConnection | None = None

    def stop(self):
        self.cancel.set()
        connection = self.connection
        sock = connection.sock if connection else None
        if sock:
            with contextlib.suppress(OSError):
                sock.shutdown(socket.SHUT_RDWR)


class Server(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, address, port, worker):
        self.worker = worker
        self.slots = threading.BoundedSemaphore(12)
        super().__init__((address, port), Handler)

    def verify_request(self, request, address):
        return self.worker.valid_peer(address[0])

    def process_request(self, request, address):
        if self.slots.acquire(blocking=False):
            super().process_request(request, address)
        else:
            self.shutdown_request(request)

    def process_request_thread(self, request, address):
        try:
            request.settimeout(12)
            secured = self.worker.server_tls.wrap_socket(request, server_side=True)
            super().process_request_thread(secured, address)
        except OSError:
            request.close()
        finally:
            self.slots.release()


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def reply(self, status, value=None):
        body = json_bytes(value) if value is not None else b""
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def length(self):
        values = self.headers.get_all("Content-Length") or []
        if (len(values) != 1 or self.headers.get("Transfer-Encoding")
                or not re.fullmatch(r"[0-9]{1,15}", values[0])):
            raise ValueError("invalid Content-Length")
        return int(values[0])

    def metadata(self):
        length = self.length()
        if not 0 < length <= MAX_JSON:
            raise ValueError("invalid metadata length")
        value = json.loads(self.rfile.read(length))
        if not isinstance(value, dict):
            raise ValueError("metadata must be an object")
        return value

    def do_GET(self):
        if self.path != API + "info":
            self.reply(404)
            return
        self.reply(200, self.server.worker.info)

    def do_POST(self):
        worker = self.server.worker
        address = self.client_address[0]
        try:
            url = urlsplit(self.path)
            if url.path == API + "register":
                worker.remember(address, self.metadata())
                self.reply(200, worker.info)
            elif url.path == API + "prepare-upload":
                status, payload = worker.prepare(address, self.metadata())
                self.reply(status, payload)
            elif url.path == API + "upload":
                query = parse_qs(url.query, max_num_fields=5)
                status = worker.upload(address, query, self.length(), self.rfile, self.connection)
                self.reply(status)
            elif url.path == API + "cancel":
                query = parse_qs(url.query, max_num_fields=2)
                self.reply(200 if worker.cancel_offer(query.get("sessionId", [""])[0], address) else 403)
            else:
                self.reply(404)
        except (ValueError, UnicodeError):
            with contextlib.suppress(OSError):
                self.reply(400)
        except OSError:
            pass


class Worker:
    def __init__(self, name, folder, addrs, port, identity_dir):
        self.folder = folder.resolve()
        self.addrs = addrs
        self.lock = threading.RLock()
        self.stop = threading.Event()
        self.nudge = threading.Event()
        self.looking = False
        self.peers = {}
        self.offer = None
        self.jobs = {}
        pem, fingerprint = identity(identity_dir)
        self.info = dict(alias=label(name, "WacOS"), version="2.1", deviceModel="WacOS",
                         deviceType="desktop", fingerprint=fingerprint,
                         port=port, protocol="https", download=False)
        self.server_tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.server_tls.minimum_version = ssl.TLSVersion.TLSv1_2
        self.server_tls.load_cert_chain(pem)
        self.client_tls = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        self.client_tls.minimum_version = ssl.TLSVersion.TLSv1_2
        self.client_tls.check_hostname = False
        self.client_tls.verify_mode = ssl.CERT_NONE  # Each connection pins the advertised certificate below.
        self.client_tls.load_cert_chain(pem)

    def valid_peer(self, host):
        try:
            address = ipaddress.IPv4Address(host)
        except ValueError:
            return False
        return host not in self.addrs and any(
            address in net and address not in (net.network_address, net.broadcast_address)
            for net in self.addrs.values())

    def peer(self, address, data):
        port = data.get("port")
        key = digest(data.get("fingerprint"))
        if (not self.valid_peer(address) or data.get("protocol") != "https"
                or not isinstance(data.get("version"), str) or not data["version"].startswith("2.")
                or type(port) is not int or not 0 < port <= 65535 or not key
                or key == self.info["fingerprint"]):
            return None
        return (key, address, port, label(data.get("alias"), "LocalSend"))

    def remember(self, address, data):
        peer = self.peer(address, data)
        if peer is None:
            return
        with self.lock:
            old = self.peers.get(peer[0])
            if not old and len(self.peers) >= 64:
                return
            self.peers[peer[0]] = (peer, time.monotonic())
            if not old or old[0] != peer:
                emit("peer", id=peer[0], name=peer[3], model="LocalSend")

    def cleanup(self, offer):
        if offer.staging is not None and not any(f.connection for f in offer.files.values()):
            offer.staging.cleanup()
            offer.staging = None

    def end_offer(self, offer, reason, keep_connection=None):
        offer.cancelled = True
        offer.choice.set()
        if self.offer is offer:
            self.offer = None
            emit("lost", id=offer.id, reason=reason)
        for item in offer.files.values():
            if item.connection is not None and item.connection is not keep_connection:
                with contextlib.suppress(OSError):
                    item.connection.shutdown(socket.SHUT_RDWR)
        self.cleanup(offer)

    def prepare(self, address, data):
        info, files = data.get("info"), data.get("files")
        if not isinstance(info, dict) or not isinstance(files, dict) or not 0 < len(files) <= MAX_FILES:
            return 400, None
        parsed = {}
        for key, value in files.items():
            if (not key or len(key) > 128 or not isinstance(value, dict)
                    or not isinstance(value.get("fileName"), str) or type(value.get("size")) is not int
                    or not 0 <= value["size"] <= MAX_BYTES):
                return 400, None
            checksum = digest(value.get("sha256"))
            if value.get("sha256") is not None and not checksum:
                return 400, None
            parsed[key] = OfferFile(filename(value["fileName"]), value["size"], checksum)
        offer = Offer(address, parsed)
        if offer.total > MAX_BYTES:
            return 400, None
        with self.lock:
            if self.offer is not None:
                return 409, None
            self.offer = offer
            emit("asked", id=offer.id, sender=label(info.get("alias"), "LocalSend"),
                 model="LocalSend", files=[dict(name=f.name, size=f.size) for f in parsed.values()],
                 total=offer.total, waits=True, contact=False)
        if not offer.choice.wait(45):
            with self.lock:
                self.end_offer(offer, "Offer expired")
            return 403, None
        with self.lock:
            if not offer.accept or offer.cancelled:
                self.end_offer(offer, "Declined")
                return 403, None
            try:
                self.folder.mkdir(parents=True, exist_ok=True)
                if shutil.disk_usage(self.folder).free < offer.total:
                    raise OSError("insufficient free space")
                offer.staging = tempfile.TemporaryDirectory(prefix=".wacos-localsend-", dir=self.folder)
            except OSError:
                self.end_offer(offer, "Receive folder is unavailable or full")
                return 500, None
            offer.touched = time.monotonic()
            emit("answered", id=offer.id, how="accepted")
            return 200, dict(sessionId=offer.id, files={k: v.token for k, v in parsed.items()})

    def answer(self, key, accepted):
        with self.lock:
            offer = self.offer
            if offer and offer.id == key and not offer.choice.is_set():
                offer.accept = accepted
                offer.choice.set()

    def cancel_offer(self, key, address=None):
        with self.lock:
            offer = self.offer
            if offer is None or offer.id != key or (address and address != offer.peer_ip):
                return False
            self.end_offer(offer, "Cancelled")
            return True

    def publish(self, file):
        target = Path(file.name)
        for i in range(1000):
            name = file.name if i == 0 else f"{target.stem} ({i}){target.suffix}"
            path = self.folder / name
            try:
                if os.name == "nt":
                    file.staged.rename(path)
                else:
                    os.link(file.staged, path)
                return name
            except FileExistsError:
                continue
        raise OSError("cannot create a unique receive name")

    def upload(self, address, query, length, reader, connection):
        session, key, token = (query.get(k, [""])[0] for k in ("sessionId", "fileId", "token"))
        if not all((session, key, token)):
            return 400
        with self.lock:
            offer = self.offer
            item = offer.files.get(key) if offer and offer.id == session else None
            if (not item or offer.peer_ip != address or offer.staging is None
                    or not hmac.compare_digest(item.token.encode(), token.encode())):
                return 403
            if item.connection or item.staged is not None:
                return 409
            if length != item.size:
                return 400
            item.connection = connection
            staged = Path(offer.staging.name) / item.token
        checksum = hashlib.sha256()
        remaining = length
        last = 0
        idle_deadline = time.monotonic() + 12
        try:
            connection.setblocking(False)
            with staged.open("xb") as output:
                while remaining:
                    with self.lock:
                        if offer.cancelled:
                            raise OSError("cancelled upload")
                    try:
                        block = reader.read1(min(remaining, CHUNK))
                    except (ssl.SSLWantReadError, ssl.SSLWantWriteError, BlockingIOError):
                        block = None
                    if block is None:
                        if time.monotonic() >= idle_deadline:
                            raise OSError("upload timed out")
                        self.stop.wait(0.05)
                        continue
                    if not block:
                        raise OSError("incomplete upload")
                    idle_deadline = time.monotonic() + 12
                    with self.lock:
                        if offer.cancelled:
                            raise OSError("cancelled upload")
                        offer.done += len(block)
                        offer.touched = time.monotonic()
                        if offer.touched - last > 0.15:
                            emit("incoming", id=offer.id, done=offer.done, total=offer.total)
                            last = offer.touched
                    output.write(block)
                    checksum.update(block)
                    remaining -= len(block)
            with self.lock:
                if offer.cancelled:
                    return 409
                if item.sha256 and item.sha256 != checksum.hexdigest().upper():
                    self.end_offer(offer, "Checksum mismatch", connection)
                    return 422
                item.staged = staged
                if all(f.staged for f in offer.files.values()):
                    names = [self.publish(f) for f in offer.files.values()]
                    self.offer = None
                    emit("stored", id=offer.id, folder=str(self.folder), names=names, live=False)
                return 200
        except OSError:
            with self.lock:
                self.end_offer(offer, "Upload could not be completed", connection)
            return 500
        finally:
            with contextlib.suppress(OSError):
                connection.settimeout(12)
            with self.lock:
                item.connection = None
                if self.offer is not offer:
                    self.cleanup(offer)

    def request(self, peer, route, body, job=None, length=None, timeout=6):
        key, address, port, _ = peer
        if not self.valid_peer(address):
            raise ValueError("peer is outside the selected local networks")
        connection = http.client.HTTPSConnection(address, port, timeout=min(8, timeout), context=self.client_tls)
        if job:
            job.connection = connection
        try:
            connection.connect()
            cert = connection.sock.getpeercert(binary_form=True)
            if not cert or not hmac.compare_digest(key, hashlib.sha256(cert).hexdigest().upper()):
                raise ssl.SSLError("receiver identity changed")
            connection.sock.settimeout(timeout)
            if length is None:
                headers = {"Content-Type": "application/json"}
                body = json_bytes(body)
            else:
                headers = {"Content-Type": "application/octet-stream", "Content-Length": str(length)}
            connection.request("POST", API + route, body, headers)
            response = connection.getresponse()
            raw = response.read(MAX_JSON + 1)
            if len(raw) > MAX_JSON:
                raise ValueError("oversized response")
            return response.status, json.loads(raw) if raw and response.status == 200 else {}
        finally:
            if job:
                job.connection = None
            connection.close()

    def discover(self):
        outbound = []
        for host in self.addrs:
            udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
            udp.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_IF, socket.inet_aton(host))
            udp.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_TTL, 1)
            outbound.append(udp)
        listener = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        try:
            listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            listener.bind(("", PORT))
            listener.settimeout(0.5)
            for host in self.addrs:
                listener.setsockopt(socket.IPPROTO_IP, socket.IP_ADD_MEMBERSHIP,
                                    socket.inet_aton(GROUP) + socket.inet_aton(host))
        except OSError:
            listener.close()
            listener = None
            emit("log", line="LocalSend UDP discovery unavailable. Using HTTPS registration.")
        last_announce = -float("inf")
        try:
            while not self.stop.is_set():
                now = time.monotonic()
                if self.nudge.is_set() or now - last_announce > (12 if self.looking else 35):
                    self.nudge.clear()
                    data = json_bytes(dict(self.info, announce=True))
                    for udp in outbound:
                        with contextlib.suppress(OSError):
                            udp.sendto(data, (GROUP, PORT))
                    last_announce = now
                with self.lock:
                    for key in [key for key, (_, seen) in self.peers.items() if now - seen > TTL]:
                        del self.peers[key]
                        emit("peer_gone", id=key)
                    if self.offer and now - self.offer.touched > TTL:
                        self.end_offer(self.offer, "Receive session expired")
                try:
                    if listener is None:
                        self.nudge.wait(0.5)
                        continue
                    raw, (address, _) = listener.recvfrom(8192)
                    data = json.loads(raw)
                    if not isinstance(data, dict):
                        continue
                    peer = self.peer(address, data)
                    if not peer:
                        continue
                    self.remember(address, data)
                    if data.get("announce") is True:
                        # An incoming HTTPS register can also answer our own multicast announcement.
                        self.request(peer, "register", self.info, timeout=2)
                except (ValueError, OSError, http.client.HTTPException):
                    continue
        finally:
            for udp in outbound:
                udp.close()
            if listener:
                listener.close()

    def send(self, key, peer, paths, job):
        session = None
        state, reason = "failed", "LocalSend transfer failed"
        try:
            files = {}
            metadata = {}
            for name in paths:
                path = Path(name)
                if not path.is_file() or path.is_symlink():
                    raise ValueError("Only regular files can be sent")
                file_id = secrets.token_hex(12)
                files[file_id] = path
                metadata[file_id] = dict(id=file_id, fileName=path.name, size=path.stat().st_size,
                                         fileType=mimetypes.guess_type(path.name)[0] or "application/octet-stream")
            total = sum(item["size"] for item in metadata.values())
            if total > MAX_BYTES:
                raise ValueError("Transfer exceeds the LocalSend size limit")
            code, response = self.request(peer, "prepare-upload", dict(info=self.info, files=metadata),
                                          job, timeout=60)
            if code == 401:
                raise ValueError("Receiver requires a LocalSend PIN")
            if code == 403:
                state, reason = "declined", "Receiver declined the files"
                return
            if code != 200 or not isinstance(response, dict):
                raise ValueError(f"Receiver returned HTTP {code}")
            session, tokens = response.get("sessionId"), response.get("files")
            if (not isinstance(session, str) or not 0 < len(session) <= 128
                    or not isinstance(tokens, dict) or not tokens or not tokens.keys() <= files.keys()):
                raise ValueError("Receiver supplied an invalid session")
            done = 0
            selected_total = sum(metadata[file_id]["size"] for file_id in tokens)
            for file_id, token in tokens.items():
                if not isinstance(token, str) or not 0 < len(token) <= 128:
                    raise ValueError("Receiver supplied an invalid file token")
                size = metadata[file_id]["size"]

                def chunks(source, remaining):
                    nonlocal done
                    last = 0
                    while remaining:
                        if job.cancel.is_set():
                            raise OSError("cancelled")
                        block = source.read(min(remaining, CHUNK))
                        if not block:
                            raise OSError("Selected file changed during the send")
                        yield block
                        done += len(block)
                        remaining -= len(block)
                        now = time.monotonic()
                        if now - last >= 0.15:
                            emit("send", id=key, state="sending", done=done, total=selected_total)
                            last = now

                if job.cancel.is_set():
                    raise OSError("cancelled")
                query = urlencode(dict(sessionId=session, fileId=file_id, token=token))
                with files[file_id].open("rb") as source:
                    response_code, _ = self.request(peer, "upload?" + query, chunks(source, size),
                                                    job, length=size, timeout=20)
                if response_code != 200:
                    raise ValueError(f"Upload returned HTTP {response_code}")
            state, reason = "sent", ""
        except ValueError as exc:
            reason = str(exc)
        except (OSError, http.client.HTTPException):
            if job.cancel.is_set():
                state, reason = "cancelled", "Cancelled"
        finally:
            if state == "failed" and job.cancel.is_set():
                state, reason = "cancelled", "Cancelled"
            if session and state != "sent":
                with contextlib.suppress(OSError, ValueError, http.client.HTTPException):
                    self.request(peer, "cancel?" + urlencode(dict(sessionId=session)), {}, timeout=2)
            with self.lock:
                self.jobs.pop(key, None)
            emit("send", id=key, state=state, reason=reason)

    def start_send(self, command):
        key, peer_id, paths = command.get("id"), command.get("peer"), command.get("files")
        if not isinstance(key, str) or not isinstance(peer_id, str):
            return
        with self.lock:
            entry = self.peers.get(peer_id)
            if (entry is None or not isinstance(paths, list) or not 0 < len(paths) <= MAX_FILES
                    or not all(isinstance(p, str) for p in paths) or len(self.jobs) >= 4):
                emit("send", id=key, state="failed", reason="Select a LocalSend device and up to 64 files")
                return
            if key in self.jobs:
                return
            job = Job()
            self.jobs[key] = job
        threading.Thread(target=self.send, args=(key, entry[0], paths, job), daemon=True).start()

    def run(self):
        servers = []
        try:
            for host in self.addrs:
                try:
                    server = Server(host, self.info["port"], self)
                except OSError:
                    if servers:
                        continue
                    server = Server(host, 0, self)
                self.info["port"] = server.server_port
                servers.append(server)
            self.addrs = {server.server_address[0]: self.addrs[server.server_address[0]] for server in servers}
            for server in servers:
                threading.Thread(target=server.serve_forever, daemon=True).start()
            threading.Thread(target=self.discover, daemon=True).start()
            emit("ready")
            for line in sys.stdin:
                try:
                    cmd = json.loads(line)
                    action = cmd.get("do")
                    key = cmd.get("id")
                    if action == "quit":
                        break
                    if action == "look":
                        self.looking = cmd.get("on") is True
                        self.nudge.set()
                    elif action == "send":
                        self.start_send(cmd)
                    elif action == "answer":
                        self.answer(key, cmd.get("accept") is True)
                    elif action == "cancel" and isinstance(key, str):
                        with self.lock:
                            if key in self.jobs:
                                self.jobs[key].stop()
                            else:
                                self.cancel_offer(key)
                except (ValueError, AttributeError):
                    continue
        finally:
            self.stop.set()
            self.nudge.set()
            with self.lock:
                if self.offer:
                    self.end_offer(self.offer, "Worker stopped")
                for job in self.jobs.values():
                    job.stop()
            for server in servers:
                server.shutdown()
                server.server_close()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--name", default="WacOS")
    parser.add_argument("--folder", type=Path, required=True)
    parser.add_argument("--runtime", type=Path, required=True)
    parser.add_argument("--address", action="append", required=True)
    parser.add_argument("--port", type=int, default=PORT)
    parser.add_argument("--identity-dir", type=Path)
    args = parser.parse_args()
    sys.path[:0] = [str(args.runtime / "pydeps"), str(args.runtime / "quickshare")]
    try:
        addrs = interfaces(args.address)
        if not addrs:
            raise ValueError("No configured LAN address is available")
        root = args.identity_dir or (Path(os.environ["LOCALAPPDATA"]) / "WacOS" / "LocalSend")
        Worker(args.name, args.folder, addrs, args.port, root).run()
    except (ImportError, ValueError, OSError, KeyError) as exc:
        emit("fatal", reason="LocalSend could not start", detail=str(exc))
        sys.exit(1)


if __name__ == "__main__":
    main()
