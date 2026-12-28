#!/usr/bin/env bash
# Linux SSH helper for Turtle TTY. Run as a command or source in Bash or zsh.
# Sourcing ignores the shebang. Keep array reads and indexing in Bash.
if [[ -n ${ZSH_VERSION-} ]]; then
    if [[ $ZSH_EVAL_CONTEXT == toplevel ]]; then
        exec bash -- "$0" "$@"
    fi
    typeset -g _turtle_tty_img_script
    _turtle_tty_img_script=$(print -P '%x')
    _turtle_tty_img_script=${_turtle_tty_img_script:A}
    img() { command bash -- "$_turtle_tty_img_script" "$@"; }
    return 0
fi

img() (
    set -o pipefail
    usage='Usage: img FILE [--width N | N]  (1-1024 columns, default 64)'
    case ${1-} in
        -h|--help) printf '%s\n' "$usage"; return 0 ;;
    esac
    file=${1-}
    case $# in
        1) cols=64 ;;
        2) cols=$2 ;;
        3) if [[ $2 == --width ]]; then cols=$3; else cols=; fi ;;
        *) cols= ;;
    esac
    if [[ ! $cols =~ ^[1-9][0-9]{0,3}$ ]] || (( cols > 1024 )); then
        printf '%s\n' "$usage" >&2
        return 2
    fi
    if [[ ! -f $file || ! -r $file ]]; then
        printf 'img: cannot read file %q\n' "$file" >&2
        return 1
    fi

    if [[ -n ${TMUX-} && -t 1 ]]; then
        # tmux can truncate large passthrough sequences. Pin the active pane's
        # client before drawing and never follow a change to another client.
        pane_info() {
            tmux display-message -p -t "${TMUX_PANE-}" \
                '#{session_attached} #{pane_width} #{pane_height} #{?#{&&:#{pane_active},#{window_active}},#{client_tty},}'
        }
        read -r clients pw ph tty < <(pane_info) || return 1
        if [[ ! -c $tty || ! -w $tty || ( $clients != 1 && ! -t 0 ) ]]; then
            printf 'img: run from the active tmux pane.\n' >&2
            return 1
        fi
    fi

    # Read dimensions without requiring an image decoder on the direct path.
    # Keep the limits in sync with crates/image/src/lib.rs.
    dimensions() {
        local size offset marker length depth channels count
        local -a b end
        w=0 h=0
        size=$(stat -Lc %s -- "$1") || return 1
        (( size >= 26 && size <= 8388608 )) || return 1
        read -ra b < <(od -An -v -tu1 -N26 -w26 -- "$1") || return 1
        read -ra end < <(od -An -v -tu1 -j "$((size - 12))" -N12 -- "$1") || return 1
        case "${b[*]}" in
            '137 80 78 71 13 10 26 10 0 0 0 13 73 72 68 82 '*)
                [[ ${end[*]} == '0 0 0 0 73 69 78 68 174 66 96 130' ]] || return 1
                (( b[16] == 0 && b[17] == 0 && b[20] == 0 && b[21] == 0 )) || return 1
                w=$((b[18]*256 + b[19]))
                h=$((b[22]*256 + b[23]))
                depth=${b[24]}
                if (( depth == 16 )); then
                    case ${b[25]} in
                        2) channels=3 ;;
                        6) channels=4 ;;
                        *) channels=2 ;;
                    esac
                    (( w*h*channels*2 <= 33554432 )) || return 1
                fi
                ;;
            '255 216 '*)
                [[ ${end[*]} == *' 255 217' ]] || return 1
                # Skip JPEG metadata using segment lengths, up to the frame header.
                offset=2
                for ((count=0; count<128 && offset+9<=size; count++)); do
                    read -ra b < <(od -An -v -tu1 -j "$offset" -N9 -- "$1") || return 1
                    (( b[0] == 255 )) || return 1
                    marker=${b[1]}
                    length=$((b[2]*256 + b[3]))
                    (( length >= 2 && offset + 2 + length <= size )) || return 1
                    if (( marker >= 192 && marker <= 194 )); then
                        h=$((b[5]*256 + b[6]))
                        w=$((b[7]*256 + b[8]))
                        break
                    fi
                    (( marker != 218 && marker != 217 )) || return 1
                    offset=$((offset + length + 2))
                done
                ;;
            *) return 1 ;;
        esac
        (( w > 0 && h > 0 && w <= 4096 && h <= 4096 && w*h <= 8000000 ))
    }

    # Convert just the first frame. Even uncompressed 1280x1280 RGBA fits.
    preview() {
        case $1 in
            ffmpeg)
                ffmpeg -nostdin -v error -protocol_whitelist pipe -i pipe:0 -frames:v 1 \
                    -vf "scale='min(1280,iw)':'min(1280,ih)':force_original_aspect_ratio=decrease" \
                    -pix_fmt rgba -c:v png -f image2pipe pipe:1 < "$file"
                ;;
            magick)
                magick '-[0]' -auto-orient -thumbnail '1280x1280>' -strip -depth 8 png32:- < "$file"
                ;;
            python3)
                python3 - "$file" <<'PY'
import sys
from PIL import Image, ImageOps

with Image.open(sys.argv[1]) as im:
    im.thumbnail((1280, 1280))
    ImageOps.exif_transpose(im).convert("RGBA").save(sys.stdout.buffer, "PNG")
PY
                ;;
        esac
    }

    image=$file
    if ! dimensions "$image"; then
        tmp=$(mktemp) || return 1
        trap 'rm -f -- "$tmp"' EXIT
        image=
        for tool in ffmpeg magick python3; do
            command -v "$tool" >/dev/null || continue
            if preview "$tool" > "$tmp" 2>/dev/null && dimensions "$tmp"; then
                image=$tmp
                break
            fi
        done
        if [[ -z $image ]]; then
            printf 'img: cannot preview %q. Check the file or install FFmpeg, ImageMagick (magick) or Python 3 with Pillow.\n' "$file" >&2
            return 1
        fi
    fi

    payload=$(base64 -w0 < "$image") || return 1
    if [[ -z ${TMUX-} || ! -t 1 ]]; then
        printf '\033]1337;File=inline=1;width=%d:%s\007\n' "$cols" "$payload"
        return
    fi

    # Estimate a cell width of 0.55 times its height. Leave room for the prompt.
    limit=$(( (ph-1)*20*w/(11*h) ))
    (( cols > pw )) && cols=$pw
    (( cols > limit )) && cols=$limit
    if (( cols < 1 )); then
        printf 'img: pane too small. Zoom it with the tmux prefix and z.\n' >&2
        return 1
    fi
    rows=$(( (cols*11*h + 20*w-1)/(20*w) ))
    draw() {
        if [[ $(pane_info) != "$clients $pw $ph $tty" ]]; then
            printf 'img: tmux layout or client changed. Run img again.\n' >&2
            return 1
        fi
        printf '\0337\033[%dA\033]1337;File=inline=1;width=%d:%s\007\0338' \
            "$rows" "$cols" "$payload" > "$tty"
    }

    # In a split pane, even a one-line scroll can repaint every row and
    # erase the image. Keep the shell prompt out of the pane until dismissal.
    for ((i=0; i<rows; i++)); do printf '\n'; done
    if [[ ! -t 0 ]]; then
        draw
        return
    fi
    (
        trap 'printf "\r\033[K"; tmux refresh-client -t "$tty" 2>/dev/null || :' EXIT
        trap 'exit 130' INT
        printf '%.*s\r' "$((pw-1))" 'q/Enter close  r redraw'
        draw || exit 1
        while IFS= read -rsn1 key; do
            case $key in
                ''|q|Q) break ;;
                r|R) draw || exit 1 ;;
            esac
        done
    )
)

if [[ ${BASH_SOURCE[0]} == "$0" ]]; then
    img "$@"
fi
