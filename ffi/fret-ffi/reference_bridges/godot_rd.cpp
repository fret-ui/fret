#include "bridges.hpp"

#include <cstring>
#include <unordered_set>

namespace fret::reference {

bool godot_rd(const FretRenderPacket& packet, const GodotHooks& host) {
    GodotAtlasCache local_cache{};
    auto& pages = host.atlas_cache ? host.atlas_cache->pages : local_cache.pages;
    if (packet.atlas_op_count > 0 && (packet.atlas_ops[0].flags & FRET_ATLAS_RESET) != 0) {
        pages.clear();
    }

    struct Upload {
        const FretReferenceRecorder& recorder;
        std::map<uint32_t, GodotAtlasCache::Page>& pages;
        std::unordered_set<uint32_t> dirty_pages;
    } state{host.recorder, pages, {}};
    if (!detail::create_textures(packet, host.textures)) return false;

    FretReferenceRecorder uploads{};
    uploads.user = &state;
    uploads.upload_instances = [](void* user, FretBytes bytes) {
        const auto& recorder = static_cast<Upload*>(user)->recorder;
        return recorder.upload_instances ? recorder.upload_instances(recorder.user, bytes) : 0;
    };
    uploads.upload_shelf = [](void* user, const FretAtlasOp* op, FretBytes bytes) noexcept -> int {
        try {
            auto& upload = *static_cast<Upload*>(user);
            const auto desc = detail::page_of(*op);
            const auto bpp = detail::bytes_per_texel(*op);
            auto [entry, inserted] = upload.pages.try_emplace(desc.id, GodotAtlasCache::Page{desc, {}});
            auto& page = entry->second;
            const uint64_t pitch = uint64_t{desc.extent[0]} * bpp;
            if (inserted) {
                if (desc.extent[1] > page.texels.max_size() / pitch) return 0;
                page.texels.resize(static_cast<std::size_t>(pitch * desc.extent[1]), 0);
            } else if (page.desc.format != desc.format || page.desc.extent != desc.extent ||
                       page.desc.flags != desc.flags) {
                return 0;
            }
            for (std::size_t row = 0; row < op->extent[1]; ++row) {
                const auto offset = (op->origin[1] + row) * pitch + uint64_t{op->origin[0]} * bpp;
                std::memcpy(page.texels.data() + offset, bytes.data + row * op->row_pitch,
                            static_cast<std::size_t>(op->extent[0]) * bpp);
            }
            upload.dirty_pages.insert(desc.id);
            return 1;
        } catch (...) {
            return 0;
        }
    };
    if (!fret_reference_uploads(&packet, &uploads)) return false;
    for (const uint32_t id : state.dirty_pages) {
        const auto& page = pages.at(id);
        if (!host.texture_update || !host.texture_update(page.desc, page.texels)) return false;
    }

    struct ReplayCtx {
        const FretReferenceRecorder& recorder;
        const std::map<uint32_t, GodotAtlasCache::Page>& pages;
    } replay_ctx{host.recorder, pages};
    FretReferenceRecorder replay = host.recorder;
    replay.user = &replay_ctx;
    replay.copy_rect = [](void* user, const FretPassDesc* pass) {
        const auto& r = static_cast<ReplayCtx*>(user)->recorder;
        return r.copy_rect ? r.copy_rect(r.user, pass) : 0;
    };
    replay.begin_graphics = [](void* user, const FretPassDesc* pass) {
        const auto& r = static_cast<ReplayCtx*>(user)->recorder;
        return r.begin_graphics ? r.begin_graphics(r.user, pass) : 0;
    };
    replay.end_graphics = [](void* user) {
        const auto& r = static_cast<ReplayCtx*>(user)->recorder;
        return r.end_graphics ? r.end_graphics(r.user) : 0;
    };
    replay.draw = [](void* user, const FretRenderCmd* cmd, const FretShaderGlobals* globals,
                     const uint32_t scissor[4]) {
        const auto& r = static_cast<ReplayCtx*>(user)->recorder;
        return r.draw ? r.draw(r.user, cmd, globals, scissor) : 0;
    };
    replay.host_slot = [](void* user, const FretRenderCmd* cmd, const FretGpuInstance* inst,
                          const FretShaderGlobals* globals, const uint32_t scissor[4]) {
        const auto& r = static_cast<ReplayCtx*>(user)->recorder;
        return r.host_slot ? r.host_slot(r.user, cmd, inst, globals, scissor) : 0;
    };
    replay.custom_material = [](void* user, const FretRenderCmd* cmd, const FretGpuInstance* inst,
                                FretBytes payload, const FretShaderGlobals* globals,
                                const uint32_t scissor[4]) {
        const auto& r = static_cast<ReplayCtx*>(user)->recorder;
        return r.custom_material ? r.custom_material(r.user, cmd, inst, payload, globals, scissor) : 0;
    };
    replay.texture_alpha_mode = [](void* user, uint32_t id, uint32_t* mode) {
        const auto& r = static_cast<ReplayCtx*>(user)->recorder;
        return r.texture_alpha_mode ? r.texture_alpha_mode(r.user, id, mode) : 0;
    };
    replay.has_atlas_page = [](void* user, uint32_t page_id) {
        const auto& ctx = *static_cast<ReplayCtx*>(user);
        return ctx.pages.find(page_id) != ctx.pages.end() ? 1 : 0;
    };

    // RenderingDevice receives tightly packed pages before the first draw list. The C recorder
    // ends each draw list before calling the host's texture_copy hook.
    for (std::size_t i = 0; i < packet.pass_count; ++i) {
        if (!fret_reference_replay_pass(&packet, i, &replay)) return false;
    }
    return true;
}

} // namespace fret::reference
