/* Standalone experiment: interleaved signed 16-bit little-endian stereo stdin
 * on the tested little-endian host, raw ATRAC3 stdout. Link the upstream library. */
#include "atrac3.h"

#include <stdio.h>
#include <stdlib.h>

int main(int argc, char **argv)
{
    const size_t chunks[] = {1, 31, 511, 1024, 7, 4093};
    int16_t pcm[4093 * 2];
    uint8_t out[8 * 384];
    if (argc != 2)
        return 1;
    at3_encoder *enc = at3_encoder_create(atoi(argv[1]), 2);
    if (!enc)
        return 1;

    for (size_t i = 0;; ++i) {
        const size_t want = chunks[i % (sizeof(chunks) / sizeof(*chunks))];
        const size_t count = fread(pcm, sizeof(*pcm), want * 2, stdin);
        if (count % 2 || ferror(stdin) ||
            at3_encoder_max_output(enc, count / 2) > sizeof(out)) {
            at3_encoder_destroy(enc);
            return 1;
        }
        const size_t bytes = at3_encoder_write(enc, pcm, count / 2, out);
        if (fwrite(out, 1, bytes, stdout) != bytes) {
            at3_encoder_destroy(enc);
            return 1;
        }
        if (count < want * 2)
            break;
    }
    const size_t bytes = at3_encoder_finish(enc, out);
    at3_encoder_destroy(enc);
    return fwrite(out, 1, bytes, stdout) != bytes || fflush(stdout) != 0;
}
