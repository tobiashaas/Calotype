"""Export the server's data for the local engine (ADR 008): one folder, read once by `calotype-migrate`.

    python tools/migrate/export_server.py <out-dir>
        [--database-url URL]   default: DATABASE_URL, else the dev stack (port 5543)
        S3_ENDPOINT / S3_BUCKET / S3_ACCESS_KEY / S3_SECRET_KEY as for the workers

Writes `<out-dir>/export.json` (schema `server-export-v1`) and `<out-dir>/previews/<n>.jpg`:

- profiles: every profile, also failed and deleted ones (ids kept, so Lightroom's choices stay
  valid); models are not exported — the local engine retrains on its own features
- train_jobs: per train job its photos, placeholders and accepted photos, oldest first — what
  a retrain merges
- photos: catalog UUID, current develop settings, EXIF snapshot, the preview file
- edit_results: Calotype's results per photo, oldest first — what the no-self-learning guard
  compares against

Photos are keyed by their catalog UUID, as in the local engine. Read only: nothing on the
server changes. The folder holds client photos — keep it local, never in the repository.
"""

from __future__ import annotations

import argparse
import json
import os
import sys
from pathlib import Path

import psycopg
from calotype_io.blobs import BlobNotFoundError, S3BlobStore

DEV_DATABASE_URL = "postgresql://calotype:calotype@127.0.0.1:5543/calotype"


def iso(value) -> str | None:
    return value.isoformat() if value is not None else None


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("out", type=Path)
    ap.add_argument("--database-url", default=os.environ.get("DATABASE_URL", DEV_DATABASE_URL))
    args = ap.parse_args()
    url = args.database_url.replace("postgresql+psycopg://", "postgresql://")
    os.environ.setdefault("S3_ENDPOINT", "http://127.0.0.1:9200")

    previews_dir = args.out / "previews"
    previews_dir.mkdir(parents=True, exist_ok=True)
    blobs = S3BlobStore.from_env()

    with psycopg.connect(url) as conn, conn.cursor() as cur:
        cur.execute(
            """SELECT id, name, genre, format_type, color_type, status, version, base_preset, retouch,
                      accepted_marker, failure_reason, deleted_at, created_at
               FROM profiles ORDER BY created_at, id"""
        )
        profiles = [
            {
                "id": str(r[0]), "name": r[1], "genre": r[2], "format_type": r[3], "color_type": r[4],
                "status": r[5], "version": r[6], "base_preset": r[7] or {}, "retouch": r[8] or {},
                "accepted_marker": r[9], "failure_reason": r[10], "deleted": r[11] is not None,
                "created_at": iso(r[12]),
            }
            for r in cur.fetchall()
        ]

        cur.execute("SELECT id, lr_catalog_uuid FROM photos")
        uuid_of = {str(pid): uuid for pid, uuid in cur.fetchall()}

        def uuids(ids) -> list[str]:
            return [uuid_of[str(i)] for i in ids or () if str(i) in uuid_of]

        cur.execute(
            """SELECT id, profile_id, payload, created_at FROM jobs
               WHERE kind = 'train' AND profile_id IS NOT NULL ORDER BY created_at, id"""
        )
        train_jobs = [
            {
                "job_id": str(r[0]), "profile_id": str(r[1]),
                "photos": uuids(r[2].get("photo_ids")),
                "untouched": r[2].get("untouched") or {},
                "accepted": uuids(r[2].get("accepted")),
                "created_at": iso(r[3]),
            }
            for r in cur.fetchall()
        ]

        cur.execute(
            """SELECT r.job_id, r.photo_id, r.profile_id, r.lr_settings, r.created_at
               FROM edit_results r ORDER BY r.created_at, r.id"""
        )
        edit_results = [
            {
                "job_id": str(r[0]), "photo": uuid_of[str(r[1])],
                "profile_id": str(r[2]) if r[2] else None, "lr_settings": r[3] or {},
                "created_at": iso(r[4]),
            }
            for r in cur.fetchall()
            if str(r[1]) in uuid_of
        ]

        cur.execute(
            "SELECT id, lr_catalog_uuid, lr_develop_settings, exif_snapshot FROM photos ORDER BY created_at, id"
        )
        photos, missing = [], 0
        for n, (pid, uuid, settings, exif) in enumerate(cur.fetchall()):
            name = f"previews/{n}.jpg"
            target = args.out / name
            if not target.exists():
                try:
                    target.write_bytes(blobs.preview(pid))
                except BlobNotFoundError:
                    missing += 1
                    name = None
            photos.append({"uuid": uuid, "settings": settings or {}, "exif": exif or {}, "preview": name})
            if n % 500 == 0:
                print(f"  {n} photos ...", flush=True)

    export = {
        "schema_version": "server-export-v1",
        "profiles": profiles,
        "train_jobs": train_jobs,
        "photos": photos,
        "edit_results": edit_results,
    }
    (args.out / "export.json").write_text(json.dumps(export), encoding="utf-8")
    print(
        f"{len(profiles)} profiles, {len(train_jobs)} train jobs, {len(photos)} photos "
        f"({missing} without preview), {len(edit_results)} edit results -> {args.out}"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
