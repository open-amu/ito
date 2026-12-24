// A new peer has no upload history. Allow its next full block to
// overlap the first read without raising the existing high watermark.
// Only Upload::acquire enforces the hard session-wide buffer count.
#pragma once

#include "ito_lt.h"
#include <libtorrent/settings_pack.hpp>

namespace ito::native::torrent {
struct SendLimits {
    using sp = lt::settings_pack;
    static constexpr int window = 2 * ITO_LT_BLOCK;

    static void apply(sp& settings)
    {
        settings.set_int(sp::max_allowed_in_request_queue, ITO_LT_UPLOAD_JOBS);
        settings.set_int(sp::send_buffer_watermark, window);
        settings.set_int(sp::send_buffer_low_watermark, window);
    }

    static bool matches(sp const& settings)
    {
        return settings.get_int(sp::max_allowed_in_request_queue) == ITO_LT_UPLOAD_JOBS
            && settings.get_int(sp::send_buffer_watermark) == window
            && settings.get_int(sp::send_buffer_low_watermark) == window;
    }
};
}
