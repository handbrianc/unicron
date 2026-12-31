#!/bin/sh
set -eu

if [ "$#" -ne 2 ]; then
    echo "Usage: sh tests/container-runtime.sh SLIM_IMAGE FULL_IMAGE" >&2
    exit 2
fi

for image do
    for identity in 1000:1000 23456:34567 33:33 23456:0 0:34567; do
        docker run --rm --user "$identity" "$image" /bin/sh -ec '
            case "$(id -u)" in 0) user=root ;; *) user=unicron ;; esac
            case "$(id -g)" in 0) group=root ;; *) group=unicron ;; esac
            test "$(id -un)" = "$user"
            test "$(id -gn)" = "$group"
            ssh -G example.invalid 2>/dev/null | grep -Fx "user $user"
        '
    done
    container=$(docker create --user 23456:34567 "$image" /bin/sh -ec \
        'test "$(id -un)" = unicron && ssh -G example.invalid 2>/dev/null | grep -Fx "user unicron"')
    if ! docker start -a "$container" || ! docker start -a "$container"; then
        docker rm -f "$container" >/dev/null
        exit 1
    fi
    docker rm "$container" >/dev/null
done

project="unicron-volume-test-$$"
volume="${project}_projects"
if docker volume inspect "$volume" >/dev/null 2>&1; then
    echo "Refusing to reuse existing volume $volume" >&2
    exit 1
fi
cleanup() {
    docker compose -p "$project" down -v --remove-orphans >/dev/null 2>&1
}
trap cleanup EXIT

UNICRON_PROJECTS_HOST_PATH=projects UNICRON_UID=23456 UNICRON_GID=34567 \
    docker compose -p "$project" -f docker-compose.yml -f - up --no-build --exit-code-from app app <<'YAML'
services:
  app:
    image: alpine:3.22
    build: !reset null
    entrypoint: ["/bin/sh", "-ec"]
    command: ["mkdir /custom/projects/app-created"]
    restart: "no"
    ports: !reset []
    depends_on: !override
      projects-init:
        condition: service_completed_successfully
    volumes: !override
      - projects:/custom/projects
YAML
UNICRON_PROJECTS_HOST_PATH=projects UNICRON_UID=23456 UNICRON_GID=34567 \
    docker compose -p "$project" up --exit-code-from projects-init projects-init
docker run --rm --user 23456:34567 -v "$volume:/volume" alpine:3.22 \
    sh -ec 'test "$(stat -c %u:%g /volume)" = 23456:34567; test -d /volume/app-created; mkdir /volume/project; touch /volume/project/file'
docker run --rm -v "$volume:/volume" alpine:3.22 sh -ec \
    'chown 1234:1234 /volume/project/file'
UNICRON_PROJECTS_HOST_PATH=projects UNICRON_UID=23457 UNICRON_GID=34568 \
    docker compose -p "$project" up --exit-code-from projects-init projects-init
docker run --rm -v "$volume:/volume" alpine:3.22 sh -ec \
    'test "$(stat -c %u:%g /volume)" = 23457:34568; test "$(stat -c %u:%g /volume/project/file)" = 1234:1234'
UNICRON_PROJECTS_HOST_PATH=projects UNICRON_UID=23457 UNICRON_GID=34568 \
    docker compose -p "$project" run --rm --no-deps --cap-add DAC_OVERRIDE \
        --entrypoint /bin/sh projects-init -ec 'chown -R "$PROJECTS_UID:$PROJECTS_GID" /volume'
docker run --rm -v "$volume:/volume" alpine:3.22 sh -ec \
    'test "$(stat -c %u:%g /volume/project/file)" = 23457:34568'
UNICRON_PROJECTS_HOST_PATH=./projects UNICRON_UID=23458 UNICRON_GID=34569 \
    docker compose -p "$project" run --rm --no-deps projects-init
docker run --rm -v "$volume:/volume" alpine:3.22 sh -ec \
    'test "$(stat -c %u:%g /volume)" = 23457:34568'
