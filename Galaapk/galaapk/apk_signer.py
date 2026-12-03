"""Pure-Python ZIP aligner and APK Signature Scheme v2 signer.

No JDK, apksigner, or zipalign required. Streams large APKs in chunks so
multi-hundred-MB or multi-GB Galgame APKs sign with minimal RAM usage.
"""
from __future__ import annotations

import datetime
import hashlib
import os
import struct
import zipfile
from typing import BinaryIO, Tuple

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import padding, rsa
from cryptography.x509.oid import NameOID


APK_SIG_BLOCK_MAGIC = b"APK Sig Block 42"
APK_SIGNATURE_SCHEME_V2_BLOCK_ID = 0x7109871A
SIG_ALG_RSA_PKCS1_V1_5_SHA256 = 0x0103
CHUNK_SIZE = 1024 * 1024  # 1 MiB per APK v2 spec


def _lp(data: bytes) -> bytes:
    """uint32-LE length-prefixed byte string."""
    return struct.pack("<I", len(data)) + data


def ensure_keystore(keystore_dir: str) -> Tuple[rsa.RSAPrivateKey, bytes]:
    """Load or generate a persistent RSA-2048 signing key and DER certificate."""
    os.makedirs(keystore_dir, exist_ok=True)
    key_path = os.path.join(keystore_dir, "galaapk_release.key.pem")
    cert_path = os.path.join(keystore_dir, "galaapk_release.cert.der")

    if os.path.exists(key_path) and os.path.exists(cert_path):
        with open(key_path, "rb") as f:
            priv_key = serialization.load_pem_private_key(f.read(), password=None)
        with open(cert_path, "rb") as f:
            cert_der = f.read()
        return priv_key, cert_der

    priv_key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    subject = issuer = x509.Name(
        [
            x509.NameAttribute(NameOID.COUNTRY_NAME, "US"),
            x509.NameAttribute(NameOID.ORGANIZATION_NAME, "Galaapk"),
            x509.NameAttribute(NameOID.COMMON_NAME, "Galaapk"),
        ]
    )
    now = datetime.datetime.now(datetime.timezone.utc)
    cert = (
        x509.CertificateBuilder()
        .subject_name(subject)
        .issuer_name(issuer)
        .public_key(priv_key.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(now - datetime.timedelta(days=1))
        .not_valid_after(now + datetime.timedelta(days=3650 * 3))
        .sign(priv_key, hashes.SHA256())
    )
    cert_der = cert.public_bytes(serialization.Encoding.DER)

    with open(key_path, "wb") as f:
        f.write(
            priv_key.private_bytes(
                encoding=serialization.Encoding.PEM,
                format=serialization.PrivateFormat.PKCS8,
                encryption_algorithm=serialization.NoEncryption(),
            )
        )
    with open(cert_path, "wb") as f:
        f.write(cert_der)

    return priv_key, cert_der


class AlignedZipWriter:
    """ZipFile wrapper that aligns uncompressed (ZIP_STORED) entries.

    - `.so` files are aligned to 16384 bytes (satisfies both 4 KB and Android 15/16 16 KB pages).
    - All other uncompressed entries are aligned to 4 bytes.
    """

    def __init__(self, path: str):
        self.zf = zipfile.ZipFile(path, "w", allowZip64=True)

    def __enter__(self) -> "AlignedZipWriter":
        return self

    def __exit__(self, exc_type, exc_val, exc_tb) -> None:
        self.zf.close()

    def _compute_padding(self, arcname: str, align: int) -> bytes:
        cur_pos = self.zf.fp.tell()
        name_bytes = arcname.encode("utf-8")
        # Local file header is 30 bytes + filename length + extra length
        header_end = cur_pos + 30 + len(name_bytes)
        rem = header_end % align
        pad_len = (align - rem) % align
        return b"\x00" * pad_len

    def write_bytes(
        self,
        arcname: str,
        data: bytes,
        compress_type: int = zipfile.ZIP_STORED,
        align: int | None = None,
    ) -> None:
        zinfo = zipfile.ZipInfo(arcname, date_time=(2024, 1, 1, 0, 0, 0))
        zinfo.compress_type = compress_type
        if compress_type == zipfile.ZIP_STORED:
            if align is None:
                align = 16384 if arcname.endswith(".so") else 4
            zinfo.extra = self._compute_padding(arcname, align)
        self.zf.writestr(zinfo, data, compress_type=compress_type)

    def write_file(
        self,
        src_path: str,
        arcname: str,
        compress_type: int = zipfile.ZIP_STORED,
        align: int | None = None,
    ) -> None:
        zinfo = zipfile.ZipInfo(arcname, date_time=(2024, 1, 1, 0, 0, 0))
        zinfo.compress_type = compress_type
        zinfo.file_size = os.path.getsize(src_path)
        if compress_type == zipfile.ZIP_STORED:
            if align is None:
                align = 16384 if arcname.endswith(".so") else 4
            zinfo.extra = self._compute_padding(arcname, align)
        with self.zf.open(zinfo, "w", force_zip64=(zinfo.file_size >= 0xFFFFFFFF)) as dst:
            with open(src_path, "rb") as src:
                while True:
                    buf = src.read(4 * 1024 * 1024)
                    if not buf:
                        break
                    dst.write(buf)

    def write_stream(
        self,
        arcname: str,
        file_size: int,
        writer_fn,
        compress_type: int = zipfile.ZIP_STORED,
        align: int | None = None,
    ) -> None:
        zinfo = zipfile.ZipInfo(arcname, date_time=(2024, 1, 1, 0, 0, 0))
        zinfo.compress_type = compress_type
        zinfo.file_size = file_size
        if compress_type == zipfile.ZIP_STORED:
            if align is None:
                align = 16384 if arcname.endswith(".so") else 4
            zinfo.extra = self._compute_padding(arcname, align)
        with self.zf.open(zinfo, "w", force_zip64=(file_size >= 0xFFFFFFFF)) as dst:
            writer_fn(dst)


def _find_eocd(f: BinaryIO, file_size: int) -> Tuple[int, bytes, int, int]:
    """Return (eocd_offset, eocd_bytes, cd_size, cd_offset)."""
    search_len = min(file_size, 65557)
    f.seek(file_size - search_len)
    tail = f.read(search_len)
    idx = tail.rfind(b"PK\x05\x06")
    if idx == -1:
        raise ValueError("ZIP End of Central Directory (EOCD) not found")
    eocd_offset = file_size - search_len + idx
    eocd_bytes = tail[idx:]
    cd_size, cd_offset = struct.unpack_from("<II", eocd_bytes, 12)
    return eocd_offset, eocd_bytes, cd_size, cd_offset


def _hash_stream_chunks(f: BinaryIO, start: int, length: int) -> list[bytes]:
    digests: list[bytes] = []
    f.seek(start)
    remaining = length
    while remaining > 0:
        to_read = min(CHUNK_SIZE, remaining)
        chunk = f.read(to_read)
        if not chunk:
            break
        h = hashlib.sha256()
        h.update(b"\xa5")
        h.update(struct.pack("<I", len(chunk)))
        h.update(chunk)
        digests.append(h.digest())
        remaining -= len(chunk)
    return digests


def _hash_bytes_chunks(data: bytes) -> list[bytes]:
    digests: list[bytes] = []
    pos = 0
    n = len(data)
    while pos < n:
        chunk = data[pos : pos + CHUNK_SIZE]
        h = hashlib.sha256()
        h.update(b"\xa5")
        h.update(struct.pack("<I", len(chunk)))
        h.update(chunk)
        digests.append(h.digest())
        pos += len(chunk)
    return digests


def sign_apk_v2(apk_path: str, keystore_dir: str) -> None:
    """Sign an aligned APK in-place using APK Signature Scheme v2 (RSA-2048/SHA-256)."""
    priv_key, cert_der = ensure_keystore(keystore_dir)
    pub_key_der = priv_key.public_key().public_bytes(
        encoding=serialization.Encoding.DER,
        format=serialization.PublicFormat.SubjectPublicKeyInfo,
    )

    file_size = os.path.getsize(apk_path)
    with open(apk_path, "r+b") as f:
        eocd_offset, eocd_bytes, cd_size, cd_offset = _find_eocd(f, file_size)
        if cd_offset + cd_size != eocd_offset:
            raise ValueError(
                f"Unexpected ZIP layout (cd_offset={cd_offset}, cd_size={cd_size}, eocd={eocd_offset})"
            )

        # Read Central Directory into memory (small: a few KB)
        f.seek(cd_offset)
        cd_bytes = f.read(cd_size)

        # Compute 1 MiB chunk SHA-256 digests over the 3 APK sections:
        # 1. ZIP entries [0, cd_offset)
        # 2. Central Directory [cd_offset, eocd_offset)
        # 3. EOCD (with cd_offset equal to start of signing block, i.e. original cd_offset)
        chunk_digests = _hash_stream_chunks(f, 0, cd_offset)
        chunk_digests.extend(_hash_bytes_chunks(cd_bytes))
        chunk_digests.extend(_hash_bytes_chunks(eocd_bytes))

        top_hash = hashlib.sha256()
        top_hash.update(b"\x5a")
        top_hash.update(struct.pack("<I", len(chunk_digests)))
        for d in chunk_digests:
            top_hash.update(d)
        content_digest = top_hash.digest()

        # Build APK Signature Scheme v2 signer block
        digest_entry = _lp(struct.pack("<I", SIG_ALG_RSA_PKCS1_V1_5_SHA256) + _lp(content_digest))
        digests_seq = _lp(digest_entry)
        certs_seq = _lp(_lp(cert_der))
        attrs_seq = _lp(b"")
        signed_data = digests_seq + certs_seq + attrs_seq

        signature = priv_key.sign(signed_data, padding.PKCS1v15(), hashes.SHA256())
        sig_entry = _lp(struct.pack("<I", SIG_ALG_RSA_PKCS1_V1_5_SHA256) + _lp(signature))
        sigs_seq = _lp(sig_entry)

        signer = _lp(signed_data) + sigs_seq + _lp(pub_key_der)
        v2_value = _lp(_lp(signer))

        pair = struct.pack("<QI", 4 + len(v2_value), APK_SIGNATURE_SCHEME_V2_BLOCK_ID) + v2_value
        block_size = len(pair) + 8 + 16  # pairs + size_of_block(8) + magic(16)
        signing_block = (
            struct.pack("<Q", block_size)
            + pair
            + struct.pack("<Q", block_size)
            + APK_SIG_BLOCK_MAGIC
        )

        # Update EOCD cd_offset to point past the inserted signing block
        new_cd_offset = cd_offset + len(signing_block)
        new_eocd = bytearray(eocd_bytes)
        struct.pack_into("<I", new_eocd, 16, new_cd_offset)

        # Write signing_block + cd_bytes + new_eocd in-place starting at cd_offset
        f.seek(cd_offset)
        f.write(signing_block)
        f.write(cd_bytes)
        f.write(new_eocd)
        f.truncate()
