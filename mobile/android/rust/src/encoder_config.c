/* Reads SVT-AV2's settings with its own header, so that Rust needs no copy of the struct. */
#include "svt_av2_enc.h"

double av2call_frame_rate(const SvtAv2EncConfiguration *config) {
    if (config->frame_rate_denominator == 0)
        return 0;
    return (double)config->frame_rate_numerator / config->frame_rate_denominator;
}
