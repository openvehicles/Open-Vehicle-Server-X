#!/usr/bin/env bash
# Copyright (C) 2026 Open Vehicles Limited.
# SPDX-License-Identifier: MIT. Full terms: the LICENSE file at the repository root.
#
# Part of OVMS Server X (https://openvehicles.com/), the Rust rewrite of the OVMS vehicle server.

# Development certificates for ovms-server-x.
#
# Writes a local CA and a localhost leaf into config/ at the repository root,
# whatever the current directory is:
#   config/ovms-ca.key   config/ovms-ca.crt
#   config/ovms.key      config/ovms.crt
#   config/ovms-chain.crt   (leaf, then CA)
#
# Usage: tools/dev-cert.sh [--force] [--out DIR] [name ...]
# --out writes the five files into DIR. The default is config/ at the
# repository root.
# An argument that parses as an IP address is added as an IP SAN. Anything
# else is added as a DNS SAN. localhost, 127.0.0.1, and ::1 are always set.
#
# config/ is git-ignored. These are development certificates only.
# Do not use them in production.

set -euo pipefail

# True when value is a dotted-quad IPv4 address with octets 0-255.
is_ipv4()
  {
  local value="$1"
  local octet
  if [[ ! "$value" =~ ^([0-9]{1,3})\.([0-9]{1,3})\.([0-9]{1,3})\.([0-9]{1,3})$ ]]
    then
    return 1
    fi
  for octet in "${BASH_REMATCH[1]}" "${BASH_REMATCH[2]}" "${BASH_REMATCH[3]}" "${BASH_REMATCH[4]}"
    do
    if ((10#$octet > 255))
      then
      return 1
      fi
    done
  return 0
  }

# Split one side of an IPv6 address into its hex groups, counting them into
# the global group_count (0 for an empty side, 1 on a malformed one).
count_groups()
  {
  local side="$1"
  local field
  local rest="$side"
  group_count=0
  if [[ -z "$side" ]]
    then
    return 0
    fi
  while [[ -n "$rest" ]]
    do
    if [[ "$rest" == *:* ]]
      then
      field="${rest%%:*}"
      rest="${rest#*:}"
      else
      field="$rest"
      rest=""
      fi
    if [[ -z "$field" || ! "$field" =~ ^[0-9A-Fa-f]{1,4}$ ]]
      then
      return 1
      fi
    group_count=$((group_count + 1))
    done
  return 0
  }

# True when value is a valid IPv6 address, compressed or not, with or
# without an embedded IPv4 tail.
is_ipv6()
  {
  local value="$1"
  local v4count=0
  local compress=0
  local left
  local right
  local n=0
  local side_count
  if [[ "$value" != *:* || "$value" == *::*::* || "$value" == *:::* ]]
    then
    return 1
    fi
  if [[ "$value" == *.* ]]
    then
    local v4="${value##*:}"
    local front="${value%:*}"
    if [[ "$front" == *.* ]] || ! is_ipv4 "$v4" || [[ -z "$front" ]]
      then
      return 1
      fi
    value="$front"
    v4count=2
    fi
  if [[ "$value" == *::* ]]
    then
    compress=1
    left="${value%%::*}"
    right="${value#*::}"
    else
    left="$value"
    right=""
    fi
  if ! count_groups "$left"
    then
    return 1
    fi
  n=$group_count
  if ! count_groups "$right"
    then
    return 1
    fi
  side_count=$group_count
  n=$((n + side_count + v4count))
  if ((compress == 1))
    then
    if ((n < 8))
      then
      return 0
      fi
    return 1
    fi
  if ((n == 8))
    then
    return 0
    fi
  return 1
  }

# True when value is an IPv4 or IPv6 address.
is_ip()
  {
  if is_ipv4 "$1" || is_ipv6 "$1"
    then
    return 0
    fi
  return 1
  }

# Print a diagnostic and exit 1.
die()
  {
  printf '%s\n' "tools/dev-cert.sh: $*" >&2
  exit 1
  }

# Refuse a certificate signed with SHA-1.
reject_weak_signature()
  {
  local label="$1"
  local cert="$2"
  local text
  text="$(openssl x509 -noout -text -in "$cert")"
  if printf '%s\n' "$text" | grep -Eiq 'sha-?1'
    then
    die "$label certificate is signed with SHA-1"
    fi
  }

# Assert the CA and leaf subjects are distinct and named as documented.
assert_distinct_subjects()
  {
  local ca_cert="$1"
  local leaf_cert="$2"
  local ca_subject
  local leaf_subject
  ca_subject="$(openssl x509 -noout -subject -in "$ca_cert")"
  leaf_subject="$(openssl x509 -noout -subject -in "$leaf_cert")"
  if [[ "$ca_subject" == "$leaf_subject" ]]
    then
    die "CA and leaf subjects are the same ($ca_subject)"
    fi
  case "$ca_subject" in
    *ovms-dev-ca*) ;;
    *) die "CA subject is not CN=ovms-dev-ca ($ca_subject)" ;;
  esac
  case "$leaf_subject" in
    *localhost*) ;;
    *) die "leaf subject is not CN=localhost ($leaf_subject)" ;;
  esac
  }

DEV_CERT_WORKDIR=""

# Remove the scratch OpenSSL config directory on exit.
cleanup()
  {
  if [[ -n "${DEV_CERT_WORKDIR}" ]]
    then
    rm -rf "${DEV_CERT_WORKDIR}"
    DEV_CERT_WORKDIR=""
    fi
  }

# Parse the arguments, generate the CA and leaf, verify them, and move the
# five files into place.
main()
  {
  local root
  local force=0
  local out="config"
  local take_out=0
  local arg
  local name
  local -a names=()
  local -a outputs=()
  local path
  local cnf
  local dns_i=1
  local ip_i=2
  local kind
  root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
  cd "$root"

  for arg in "$@"
    do
    if ((take_out))
      then
      out="$arg"
      take_out=0
    elif [[ "$arg" == "--force" ]]
      then
      force=1
    elif [[ "$arg" == "--out" ]]
      then
      take_out=1
    elif [[ "$arg" == "-h" || "$arg" == "--help" ]]
      then
      printf '%s\n' "usage: tools/dev-cert.sh [--force] [--out DIR] [name ...]"
      exit 0
    elif [[ "$arg" == -* ]]
      then
      die "unknown option: $arg"
    else
      names[${#names[@]}]="$arg"
    fi
    done
  if ((take_out))
    then
    die "--out needs a directory"
    fi
  mkdir -p "$out"

  for name in "${names[@]+"${names[@]}"}"
    do
    if [[ -z "$name" || ${#name} -gt 253 || ! "$name" =~ ^[A-Za-z0-9._:-]+$ ]]
      then
      die "not a DNS name or IP address: $name"
      fi
    done

  outputs=(
    "$out/ovms-ca.key"
    "$out/ovms-ca.crt"
    "$out/ovms.key"
    "$out/ovms.crt"
    "$out/ovms-chain.crt"
    )
  if ((force == 0))
    then
    for path in "${outputs[@]}"
      do
      if [[ -e "$path" ]]
        then
        die "$path already exists (pass --force to overwrite)"
        fi
      done
    fi

  command -v openssl >/dev/null 2>&1 || die "openssl is not on PATH"
  mkdir -p config
  trap cleanup EXIT
  DEV_CERT_WORKDIR="$(mktemp -d)"
  cnf="${DEV_CERT_WORKDIR}/dev-cert.cnf"
  umask 077

  # LibreSSL 3.3.6 ignores -subj when the config has prompt = no and a
  # distinguished_name section, so the CA and the leaf each have their own
  # config. The DN is the CN in that file, not -subj.
  {
    printf '%s\n' \
      "[ req ]" \
      "distinguished_name = req_dn" \
      "prompt = no" \
      "string_mask = utf8only" \
      "" \
      "[ req_dn ]" \
      "CN = ovms-dev-ca" \
      "" \
      "[ v3_ca ]" \
      "basicConstraints = critical,CA:TRUE" \
      "keyUsage = critical,keyCertSign,cRLSign" \
      "subjectKeyIdentifier = hash"
  } >"${DEV_CERT_WORKDIR}/ca.cnf"
  {
    printf '%s\n' \
      "[ req ]" \
      "distinguished_name = req_dn" \
      "prompt = no" \
      "string_mask = utf8only" \
      "" \
      "[ req_dn ]" \
      "CN = localhost" \
      "" \
      "[ v3_leaf ]" \
      "basicConstraints = CA:FALSE" \
      "keyUsage = digitalSignature" \
      "extendedKeyUsage = serverAuth" \
      "subjectKeyIdentifier = hash" \
      "authorityKeyIdentifier = keyid,issuer" \
      "subjectAltName = @alt_names" \
      "" \
      "[ alt_names ]" \
      "DNS.1 = localhost" \
      "IP.1 = 127.0.0.1" \
      "IP.2 = ::1"
    for name in "${names[@]+"${names[@]}"}"
      do
      if is_ip "$name"
        then
        ip_i=$((ip_i + 1))
        kind="IP.${ip_i}"
        else
        dns_i=$((dns_i + 1))
        kind="DNS.${dns_i}"
        fi
      printf '%s = %s\n' "$kind" "$name"
      done
  } >"$cnf"

  openssl ecparam -name prime256v1 -genkey -noout -out "${DEV_CERT_WORKDIR}/ovms-ca.key"
  openssl req -new -x509 -sha256 \
    -key "${DEV_CERT_WORKDIR}/ovms-ca.key" \
    -out "${DEV_CERT_WORKDIR}/ovms-ca.crt" \
    -days 3650 \
    -config "${DEV_CERT_WORKDIR}/ca.cnf" \
    -extensions v3_ca
  openssl ecparam -name prime256v1 -genkey -noout -out "${DEV_CERT_WORKDIR}/ovms.key"
  openssl req -new -sha256 \
    -key "${DEV_CERT_WORKDIR}/ovms.key" \
    -out "${DEV_CERT_WORKDIR}/leaf.csr" \
    -config "$cnf"
  openssl x509 -req -sha256 \
    -in "${DEV_CERT_WORKDIR}/leaf.csr" \
    -CA "${DEV_CERT_WORKDIR}/ovms-ca.crt" \
    -CAkey "${DEV_CERT_WORKDIR}/ovms-ca.key" \
    -CAserial "${DEV_CERT_WORKDIR}/ca.srl" \
    -CAcreateserial \
    -out "${DEV_CERT_WORKDIR}/ovms.crt" \
    -days 825 \
    -extfile "$cnf" \
    -extensions v3_leaf
  cat "${DEV_CERT_WORKDIR}/ovms.crt" "${DEV_CERT_WORKDIR}/ovms-ca.crt" >"${DEV_CERT_WORKDIR}/ovms-chain.crt"
  reject_weak_signature "CA" "${DEV_CERT_WORKDIR}/ovms-ca.crt"
  reject_weak_signature "leaf" "${DEV_CERT_WORKDIR}/ovms.crt"
  assert_distinct_subjects "${DEV_CERT_WORKDIR}/ovms-ca.crt" "${DEV_CERT_WORKDIR}/ovms.crt"

  mv -f "${DEV_CERT_WORKDIR}/ovms-ca.key" "$out/ovms-ca.key"
  mv -f "${DEV_CERT_WORKDIR}/ovms-ca.crt" "$out/ovms-ca.crt"
  mv -f "${DEV_CERT_WORKDIR}/ovms.key" "$out/ovms.key"
  mv -f "${DEV_CERT_WORKDIR}/ovms.crt" "$out/ovms.crt"
  mv -f "${DEV_CERT_WORKDIR}/ovms-chain.crt" "$out/ovms-chain.crt"
  chmod 600 "$out/ovms-ca.key" "$out/ovms.key"
  chmod 644 "$out/ovms-ca.crt" "$out/ovms.crt" "$out/ovms-chain.crt"

  printf '%s\n' \
    "wrote $out/ovms-ca.key" \
    "wrote $out/ovms-ca.crt" \
    "wrote $out/ovms.key" \
    "wrote $out/ovms.crt" \
    "wrote $out/ovms-chain.crt"
  openssl verify -CAfile "$out/ovms-ca.crt" "$out/ovms.crt"
  }

if [[ "${BASH_SOURCE[0]}" == "$0" ]]
  then
  main "$@"
  fi
