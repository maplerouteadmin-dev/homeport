//! C signatures of the NVN procs, for calling them on a 32-bit (AArch32,
//! AAPCS hard-float) title.
//!
//! One character per C argument, in order, then ':' and the return:
//! `w` a 32-bit word (pointer, size_t, ptrdiff_t, int, enum, NVNboolean),
//! `L` a 64-bit integer (uint64_t, NVNbufferAddress, texture/image/sampler
//! handles, NVNcommandHandle; an even-aligned register pair or 8-byte
//! aligned stack slot), `f` float, `d` double, `?` a struct by value
//! (none in NVN). Returns: `v` void, `w` r0, `L` r0:r1, `f` s0.
//! Where a return kind is unsure `w` is used (r0 is clobbered anyway).
//! Checked against how the 64-bit handlers read their arguments, and
//! where measured against Tokyo Mirage Sessions' calls (DrawElementsBaseVertex,
//! SetDepthBounds).

/// The signature of NVN proc `name`, if known.
pub fn signature(name: &str) -> Option<&'static str> {
    Some(match name {
        "nvnBlendStateGetAdvancedMode" => "w:w",
        "nvnBlendStateGetAdvancedNormalizedDst" => "w:w",
        "nvnBlendStateGetAdvancedOverlap" => "w:w",
        "nvnBlendStateGetAdvancedPremultipliedSrc" => "w:w",
        "nvnBlendStateGetBlendEquation" => "www:v", // (bs, *modeRGB, *modeAlpha)
        "nvnBlendStateGetBlendFunc" => "wwwww:v", // (bs, *srcRGB, *dstRGB, *srcA, *dstA)
        "nvnBlendStateGetBlendTarget" => "w:w",
        "nvnBlendStateSetAdvancedMode" => "ww:v",
        "nvnBlendStateSetAdvancedNormalizedDst" => "ww:v",
        "nvnBlendStateSetAdvancedOverlap" => "ww:v",
        "nvnBlendStateSetAdvancedPremultipliedSrc" => "ww:v",
        "nvnBlendStateSetBlendEquation" => "www:v",
        "nvnBlendStateSetBlendFunc" => "wwwww:v",
        "nvnBlendStateSetBlendTarget" => "ww:v",
        "nvnBlendStateSetDefaults" => "w:v",
        "nvnBootstrapLoader" => "w:w", // (const char *name) -> proc
        "nvnBootstrapLoaderInternal" => "w:w", // [medium] assumed same shape as nvnBootstrapLoader
        "nvnBufferBuilderGetDevice" => "w:w",
        "nvnBufferBuilderGetMemoryOffset" => "w:w", // ptrdiff_t
        "nvnBufferBuilderGetMemoryPool" => "w:w",
        "nvnBufferBuilderGetSize" => "w:w", // size_t
        "nvnBufferBuilderSetDefaults" => "w:v",
        "nvnBufferBuilderSetDevice" => "ww:v",
        "nvnBufferBuilderSetStorage" => "wwww:v", // (bb, pool, ptrdiff_t offset, size_t size)
        "nvnBufferFinalize" => "w:v",
        "nvnBufferFlushMappedRange" => "www:v", // (buf, ptrdiff_t offset, size_t size)
        "nvnBufferGetAddress" => "w:L", // NVNbufferAddress
        "nvnBufferGetDebugID" => "w:L", // [medium] uint64_t debug id
        "nvnBufferGetMemoryOffset" => "w:w", // ptrdiff_t
        "nvnBufferGetMemoryPool" => "w:w",
        "nvnBufferGetSize" => "w:w", // size_t
        "nvnBufferInitialize" => "ww:w",
        "nvnBufferInvalidateMappedRange" => "www:v", // (buf, ptrdiff_t offset, size_t size)
        "nvnBufferMap" => "w:w", // void*
        "nvnBufferSetDebugLabel" => "ww:v",
        "nvnCUDAInteropFunction" => "w:w", // [low] undocumented; guessed one pointer in, pointer out
        "nvnChannelMaskStateGetChannelMask" => "wwwwww:v", // (cms, index, *r, *g, *b, *a)
        "nvnChannelMaskStateSetChannelMask" => "wwwwww:v", // (cms, index, r, g, b, a)
        "nvnChannelMaskStateSetDefaults" => "w:v",
        "nvnColorStateGetAlphaTest" => "w:w",
        "nvnColorStateGetBlendEnable" => "ww:w",
        "nvnColorStateGetLogicOp" => "w:w",
        "nvnColorStateSetAlphaTest" => "ww:v",
        "nvnColorStateSetBlendEnable" => "www:v",
        "nvnColorStateSetDefaults" => "w:v",
        "nvnColorStateSetLogicOp" => "ww:v",
        "nvnCommandBufferAddCommandMemory" => "wwww:v", // (cmd, pool, ptrdiff_t offset, size_t size)
        "nvnCommandBufferAddControlMemory" => "www:v", // (cmd, void *memory, size_t size)
        "nvnCommandBufferBarrier" => "ww:v",
        "nvnCommandBufferBeginRecording" => "w:v",
        "nvnCommandBufferBeginTransformFeedback" => "wL:v", // (cmd, NVNbufferAddress control)
        "nvnCommandBufferBindBlendState" => "ww:v",
        "nvnCommandBufferBindChannelMaskState" => "ww:v",
        "nvnCommandBufferBindColorState" => "ww:v",
        "nvnCommandBufferBindCoverageModulationTable" => "ww:v", // (cmd, const float *entries)
        "nvnCommandBufferBindDepthStencilState" => "ww:v",
        "nvnCommandBufferBindImage" => "wwwL:v", // (cmd, stage, index, NVNimageHandle)
        "nvnCommandBufferBindImages" => "wwwww:v", // (cmd, stage, first, count, const NVNimageHandle*)
        "nvnCommandBufferBindMultisampleState" => "ww:v",
        "nvnCommandBufferBindPolygonState" => "ww:v",
        "nvnCommandBufferBindProgram" => "www:v", // (cmd, program, stageBits)
        "nvnCommandBufferBindSeparateSampler" => "wwwL:v", // (cmd, stage, index, NVNseparateSamplerHandle)
        "nvnCommandBufferBindSeparateSamplers" => "wwwww:v", // (cmd, stage, first, count, const handle*)
        "nvnCommandBufferBindSeparateTexture" => "wwwL:v", // (cmd, stage, index, NVNseparateTextureHandle)
        "nvnCommandBufferBindSeparateTextures" => "wwwww:v", // (cmd, stage, first, count, const handle*)
        "nvnCommandBufferBindStorageBuffer" => "wwwLw:v", // (cmd, stage, index, NVNbufferAddress, size_t size)
        "nvnCommandBufferBindStorageBuffers" => "wwwww:v", // (cmd, stage, first, count, const NVNbufferRange*)
        "nvnCommandBufferBindTexture" => "wwwL:v", // (cmd, stage, index, NVNtextureHandle)
        "nvnCommandBufferBindTextures" => "wwwww:v", // (cmd, stage, first, count, const NVNtextureHandle*)
        "nvnCommandBufferBindTransformFeedbackBuffer" => "wwLw:v", // (cmd, index, NVNbufferAddress, size_t size)
        "nvnCommandBufferBindTransformFeedbackBuffers" => "wwww:v", // (cmd, first, count, const NVNbufferRange*)
        "nvnCommandBufferBindUniformBuffer" => "wwwLw:v", // (cmd, stage, index, NVNbufferAddress, size_t size)
        "nvnCommandBufferBindUniformBuffers" => "wwwww:v", // (cmd, stage, first, count, const NVNbufferRange*)
        "nvnCommandBufferBindVertexAttribState" => "www:v", // (cmd, count, const NVNvertexAttribState*)
        "nvnCommandBufferBindVertexBuffer" => "wwLw:v", // (cmd, index, NVNbufferAddress, size_t size)
        "nvnCommandBufferBindVertexBuffers" => "wwww:v", // (cmd, first, count, const NVNbufferRange*)
        "nvnCommandBufferBindVertexStreamState" => "www:v", // (cmd, count, const NVNvertexStreamState*)
        "nvnCommandBufferCallCommands" => "www:v", // (cmd, count, const NVNcommandHandle*)
        "nvnCommandBufferClearBuffer" => "wLww:v", // (cmd, NVNbufferAddress, size_t size, uint32_t value)
        "nvnCommandBufferClearColor" => "wwww:v", // (cmd, index, const float *color, mask)
        "nvnCommandBufferClearColori" => "wwww:v", // (cmd, index, const int *color, mask)
        "nvnCommandBufferClearColorui" => "wwww:v", // (cmd, index, const uint32_t *color, mask)
        "nvnCommandBufferClearDepthStencil" => "wfwww:v", // (cmd, float depth, NVNboolean depthMask, int stencil, int stencilMask)
        "nvnCommandBufferClearTexture" => "wwwwww:v", // (cmd, tex, view, region, const float *color, mask)
        "nvnCommandBufferClearTexturei" => "wwwwww:v",
        "nvnCommandBufferClearTextureui" => "wwwwww:v",
        "nvnCommandBufferCopyBufferToBuffer" => "wLLww:v", // (cmd, NVNbufferAddress src, NVNbufferAddress dst, size_t size, flags)
        "nvnCommandBufferCopyBufferToTexture" => "wLwwww:v", // (cmd, NVNbufferAddress src, tex, view, region, flags)
        "nvnCommandBufferCopyCommands" => "www:v", // (cmd, count, const NVNcommandHandle*)
        "nvnCommandBufferCopyTextureToBuffer" => "wwwwLw:v", // (cmd, tex, view, region, NVNbufferAddress dst, flags)
        "nvnCommandBufferCopyTextureToTexture" => "wwwwwwww:v", // (cmd, src, srcView, srcRegion, dst, dstView, dstRegion, flags)
        "nvnCommandBufferCopyTextureToTextureWithCopyEngineNVX" => "wwwwwwww:v", // [low] undocumented; assumed same as CopyTextureToTexture
        "nvnCommandBufferDiscardColor" => "ww:v",
        "nvnCommandBufferDiscardDepthStencil" => "w:v",
        "nvnCommandBufferDispatchCompute" => "wwww:v",
        "nvnCommandBufferDispatchComputeIndirect" => "wL:v", // (cmd, NVNbufferAddress indirect)
        "nvnCommandBufferDownsample" => "www:v", // (cmd, src, dst)
        "nvnCommandBufferDownsampleTextureView" => "wwwww:v", // (cmd, src, srcView, dst, dstView)
        "nvnCommandBufferDrawArrays" => "wwww:v",
        "nvnCommandBufferDrawArraysIndirect" => "wwL:v", // (cmd, mode, NVNbufferAddress indirect)
        "nvnCommandBufferDrawArraysInstanced" => "wwwwww:v", // (cmd, mode, first, count, baseInstance, instanceCount)
        "nvnCommandBufferDrawElements" => "wwwwL:v", // (cmd, mode, type, count, NVNbufferAddress index)
        "nvnCommandBufferDrawElementsBaseVertex" => "wwwwLw:v", // (cmd, mode, type, count, NVNbufferAddress index, baseVertex)
        "nvnCommandBufferDrawElementsIndirect" => "wwwLL:v", // (cmd, mode, type, NVNbufferAddress index, NVNbufferAddress indirect)
        "nvnCommandBufferDrawElementsInstanced" => "wwwwLwww:v", // (cmd, mode, type, count, NVNbufferAddress index, baseVertex, baseInstance, instanceCount)
        "nvnCommandBufferDrawTexture" => "wLww:v", // (cmd, NVNtextureHandle, const NVNdrawTextureRegion *dst, *src)
        "nvnCommandBufferDrawTransformFeedback" => "wwL:v", // (cmd, mode, NVNbufferAddress control)
        "nvnCommandBufferEndRecording" => "w:L", // NVNcommandHandle
        "nvnCommandBufferEndTransformFeedback" => "wL:v", // (cmd, NVNbufferAddress control)
        "nvnCommandBufferFenceSync" => "wwww:v", // (cmd, sync, condition, flags)
        "nvnCommandBufferFinalize" => "w:v",
        "nvnCommandBufferGetCommandMemoryFree" => "w:w", // ptrdiff_t
        "nvnCommandBufferGetCommandMemorySize" => "w:w", // ptrdiff_t
        "nvnCommandBufferGetCommandMemoryUsed" => "w:w", // ptrdiff_t
        "nvnCommandBufferGetControlMemoryFree" => "w:w", // ptrdiff_t
        "nvnCommandBufferGetControlMemorySize" => "w:w", // ptrdiff_t
        "nvnCommandBufferGetControlMemoryUsed" => "w:w", // ptrdiff_t
        "nvnCommandBufferGetCopyImageStride" => "w:w", // ptrdiff_t
        "nvnCommandBufferGetCopyRowStride" => "w:w", // ptrdiff_t
        "nvnCommandBufferGetMemoryCallback" => "w:w",
        "nvnCommandBufferGetMemoryCallbackData" => "w:w",
        "nvnCommandBufferInitialize" => "ww:w",
        "nvnCommandBufferInsertDebugMarker" => "ww:v",
        "nvnCommandBufferInsertDebugMarkerDynamic" => "www:v", // (cmd, uint32 domainId, const char*)
        "nvnCommandBufferInsertDebugMarkerStatic" => "www:v", // (cmd, uint32 domainId, const char*)
        "nvnCommandBufferIsRecording" => "w:w",
        "nvnCommandBufferMultiDrawArraysIndirectCount" => "wwLLww:v", // [medium] (cmd, mode, NVNbufferAddress indirect, NVNbufferAddress count, maxDrawCount, ptrdiff_t stride)
        "nvnCommandBufferMultiDrawElementsIndirectCount" => "wwwLLLww:v", // [medium] (cmd, mode, type, NVNbufferAddress index, indirect, count, maxDrawCount, ptrdiff_t stride)
        "nvnCommandBufferPauseTransformFeedback" => "wL:v", // (cmd, NVNbufferAddress control)
        "nvnCommandBufferPopDebugGroup" => "w:v",
        "nvnCommandBufferPopDebugGroupId" => "ww:v", // (cmd, uint32 domainId)
        "nvnCommandBufferPushDebugGroup" => "ww:v",
        "nvnCommandBufferPushDebugGroupDynamic" => "www:v", // (cmd, uint32 domainId, const char*)
        "nvnCommandBufferPushDebugGroupStatic" => "www:v", // (cmd, uint32 domainId, const char*)
        "nvnCommandBufferReportCounter" => "wwL:v", // (cmd, NVNcounterType, NVNbufferAddress)
        "nvnCommandBufferReportValue" => "wwL:v", // (cmd, uint32_t value, NVNbufferAddress)
        "nvnCommandBufferResetCounter" => "ww:v",
        "nvnCommandBufferResolveDepthBuffer" => "w:v",
        "nvnCommandBufferRestoreZCullData" => "wLw:v", // (cmd, NVNbufferAddress, size_t size)
        "nvnCommandBufferResumeTransformFeedback" => "wL:v", // (cmd, NVNbufferAddress control)
        "nvnCommandBufferSaveZCullData" => "wLw:v", // (cmd, NVNbufferAddress, size_t size)
        "nvnCommandBufferSetAlphaRef" => "wf:v",
        "nvnCommandBufferSetBlendColor" => "ww:v", // (cmd, const float *rgba)
        "nvnCommandBufferSetColorReductionEnable" => "ww:v",
        "nvnCommandBufferSetColorReductionThresholds" => "wwww:v", // (cmd, NVNformatClass, conservative, aggressive)
        "nvnCommandBufferSetCommandMemoryCallbackEnabled" => "ww:v",
        "nvnCommandBufferSetConservativeRasterDilate" => "wf:v",
        "nvnCommandBufferSetConservativeRasterEnable" => "ww:v",
        "nvnCommandBufferSetCopyImageStride" => "ww:v", // ptrdiff_t
        "nvnCommandBufferSetCopyRowStride" => "ww:v", // ptrdiff_t
        "nvnCommandBufferSetDebugLabel" => "ww:v",
        "nvnCommandBufferSetDepthBounds" => "wwff:v", // (cmd, NVNboolean enable, float min, float max)
        "nvnCommandBufferSetDepthClamp" => "ww:v",
        "nvnCommandBufferSetDepthRange" => "wff:v",
        "nvnCommandBufferSetDepthRanges" => "wwww:v", // (cmd, first, count, const float*)
        "nvnCommandBufferSetInnerTessellationLevels" => "ww:v", // const float*
        "nvnCommandBufferSetLineWidth" => "wf:v",
        "nvnCommandBufferSetMemoryCallback" => "ww:v",
        "nvnCommandBufferSetMemoryCallbackData" => "ww:v",
        "nvnCommandBufferSetOuterTessellationLevels" => "ww:v", // const float*
        "nvnCommandBufferSetPatchSize" => "ww:v",
        "nvnCommandBufferSetPointSize" => "wf:v",
        "nvnCommandBufferSetPolygonOffsetClamp" => "wfff:v", // (cmd, factor, units, clamp)
        "nvnCommandBufferSetPrimitiveRestart" => "www:v", // (cmd, NVNboolean enable, int index)
        "nvnCommandBufferSetProgramSubroutines" => "wwwwww:v", // (cmd, program, stage, first, count, const int*)
        "nvnCommandBufferSetRasterizerDiscard" => "ww:v",
        "nvnCommandBufferSetRenderEnable" => "ww:v",
        "nvnCommandBufferSetRenderEnableConditional" => "wwL:v", // (cmd, NVNconditionalRenderMode, NVNbufferAddress counters)
        "nvnCommandBufferSetRenderTargets" => "wwwwww:v", // (cmd, n, colors, colorViews, depth, depthView)
        "nvnCommandBufferSetSampleMask" => "ww:v",
        "nvnCommandBufferSetSamplerPool" => "ww:v",
        "nvnCommandBufferSetScissor" => "wwwww:v",
        "nvnCommandBufferSetScissors" => "wwww:v", // (cmd, first, count, const int*)
        "nvnCommandBufferSetShaderScratchMemory" => "wwww:v", // (cmd, pool, ptrdiff_t offset, size_t size)
        "nvnCommandBufferSetStencilCullCriteria" => "wwww:v", // (cmd, NVNstencilFunc, ref, mask)
        "nvnCommandBufferSetStencilMask" => "www:v", // (cmd, NVNface, mask)
        "nvnCommandBufferSetStencilRef" => "www:v",
        "nvnCommandBufferSetStencilValueMask" => "www:v",
        "nvnCommandBufferSetSubpixelPrecisionBias" => "www:v", // (cmd, xBits, yBits)
        "nvnCommandBufferSetTexturePool" => "ww:v",
        "nvnCommandBufferSetTiledCacheAction" => "ww:v",
        "nvnCommandBufferSetTiledCacheTileSize" => "www:v", // (cmd, width, height)
        "nvnCommandBufferSetViewport" => "wwwww:v", // ints (x, y, w, h)
        "nvnCommandBufferSetViewportSwizzles" => "wwww:v", // (cmd, first, count, const NVNviewportSwizzle*)
        "nvnCommandBufferSetViewports" => "wwww:v", // (cmd, first, count, const float*)
        "nvnCommandBufferSignalEvent" => "wwwwww:v", // (cmd, event, mode, location, flags, uint32 value)
        "nvnCommandBufferTiledDownsample" => "www:v",
        "nvnCommandBufferTiledDownsampleTextureView" => "wwwww:v",
        "nvnCommandBufferUpdateUniformBuffer" => "wLwwww:v", // (cmd, NVNbufferAddress, size_t bufSize, ptrdiff_t offset, size_t size, const void*)
        "nvnCommandBufferWaitEvent" => "wwww:v", // (cmd, event, waitMode, uint32 value)
        "nvnCommandBufferWaitSync" => "ww:v",
        "nvnDepthStencilStateGetDepthFunc" => "w:w",
        "nvnDepthStencilStateGetDepthTestEnable" => "w:w",
        "nvnDepthStencilStateGetDepthWriteEnable" => "w:w",
        "nvnDepthStencilStateGetStencilFunc" => "ww:w", // (dss, NVNface)
        "nvnDepthStencilStateGetStencilOp" => "wwwww:v", // (dss, face, *fail, *depthFail, *depthPass)
        "nvnDepthStencilStateGetStencilTestEnable" => "w:w",
        "nvnDepthStencilStateSetDefaults" => "w:v",
        "nvnDepthStencilStateSetDepthFunc" => "ww:v",
        "nvnDepthStencilStateSetDepthTestEnable" => "ww:v",
        "nvnDepthStencilStateSetDepthWriteEnable" => "ww:v",
        "nvnDepthStencilStateSetStencilFunc" => "www:v",
        "nvnDepthStencilStateSetStencilOp" => "wwwww:v",
        "nvnDepthStencilStateSetStencilTestEnable" => "ww:v",
        "nvnDeviceApplyDeferredFinalizes" => "ww:v", // (dev, int age)
        "nvnDeviceBuilderGetFlags" => "w:w",
        "nvnDeviceBuilderGetReservedAddressRangesNVX" => "ww:v", // [low] undocumented NVX; guessed (builder, out struct*)
        "nvnDeviceBuilderSetDefaults" => "w:v",
        "nvnDeviceBuilderSetFlags" => "ww:v",
        "nvnDeviceBuilderSetReservedAddressRangesNVX" => "ww:v", // [low] undocumented NVX; guessed (builder, const struct*)
        "nvnDeviceFinalize" => "w:v",
        "nvnDeviceFinalizeCommandHandle" => "wL:v", // (dev, NVNcommandHandle)
        "nvnDeviceGenerateDebugDomainId" => "ww:w", // (dev, const char*) -> NVNdebugDomainId (32-bit)
        "nvnDeviceGetCurrentTimestampInNanoseconds" => "w:L", // uint64_t
        "nvnDeviceGetDepthMode" => "w:w",
        "nvnDeviceGetImageHandle" => "ww:L", // (dev, imageID) -> NVNimageHandle
        "nvnDeviceGetInteger" => "www:v", // (dev, NVNdeviceInfo, int*)
        "nvnDeviceGetProcAddress" => "ww:w",
        "nvnDeviceGetSeparateSamplerHandle" => "ww:L", // (dev, samplerID) -> 64-bit handle
        "nvnDeviceGetSeparateTextureHandle" => "ww:L", // (dev, textureID) -> 64-bit handle
        "nvnDeviceGetTexelFetchHandle" => "ww:L", // (dev, textureID) -> NVNtextureHandle
        "nvnDeviceGetTextureHandle" => "www:L", // (dev, textureID, samplerID) -> NVNtextureHandle
        "nvnDeviceGetTimestampInNanoseconds" => "ww:L", // (dev, const NVNcounterData*) -> uint64_t
        "nvnDeviceGetWindowOriginMode" => "w:w",
        "nvnDeviceInitialize" => "ww:w",
        "nvnDeviceInstallDebugCallback" => "wwww:v", // (dev, callback, void *data, NVNboolean enable)
        "nvnDeviceIsExternalDebuggerAttached" => "w:w",
        "nvnDeviceRegisterFastClearColor" => "www:w", // (dev, const float*, NVNformat) -> NVNboolean
        "nvnDeviceRegisterFastClearColori" => "www:w",
        "nvnDeviceRegisterFastClearColorui" => "www:w",
        "nvnDeviceRegisterFastClearDepth" => "wf:w", // (dev, float depth) -> NVNboolean
        "nvnDeviceSetDebugLabel" => "ww:v",
        "nvnDeviceSetDepthMode" => "ww:v",
        "nvnDeviceSetIntermediateShaderCache" => "ww:v",
        "nvnDeviceSetWindowOriginMode" => "ww:v",
        "nvnDeviceWalkDebugDatabase" => "wwww:v", // (dev, NVNdebugObjectType, callback, void *user)
        "nvnDevtoolsBootstrap" => "w:w", // [low] undocumented devtools entry; guessed (name) -> proc
        "nvnEventBuilderGetStorage" => "ww:w", // [medium] (eb, int64_t *offset) -> const NVNmemoryPool*
        "nvnEventBuilderSetDefaults" => "w:v",
        "nvnEventBuilderSetStorage" => "wwL:v", // [medium] (eb, pool, int64_t offset): NVN declares the event offset int64_t, not ptrdiff_t
        "nvnEventFinalize" => "w:v",
        "nvnEventGetValue" => "w:w", // uint32_t
        "nvnEventInitialize" => "ww:w",
        "nvnEventSignal" => "www:v", // (event, NVNeventSignalMode, uint32 value)
        "nvnMemoryPoolBuilderGetDevice" => "w:w",
        "nvnMemoryPoolBuilderGetFlags" => "w:w",
        "nvnMemoryPoolBuilderGetMemory" => "w:w", // void*
        "nvnMemoryPoolBuilderGetNativeHandleNVX" => "w:w", // [low] undocumented NVX; NvRm handle assumed 32-bit
        "nvnMemoryPoolBuilderGetReservedAddressesNVX" => "ww:v", // [low] undocumented NVX; guessed (builder, out struct*)
        "nvnMemoryPoolBuilderGetSize" => "w:w", // size_t
        "nvnMemoryPoolBuilderSetBlockLinearAddressNVX" => "wL:v", // [low] undocumented NVX; GPU VA assumed uint64
        "nvnMemoryPoolBuilderSetDefaults" => "w:v",
        "nvnMemoryPoolBuilderSetDevice" => "ww:v",
        "nvnMemoryPoolBuilderSetFlags" => "ww:v",
        "nvnMemoryPoolBuilderSetNativeHandleNVX" => "ww:v", // [low] undocumented NVX; NvRm handle assumed 32-bit
        "nvnMemoryPoolBuilderSetPitchAddressNVX" => "wL:v", // [low] undocumented NVX; GPU VA assumed uint64
        "nvnMemoryPoolBuilderSetSpecialAddressNVX" => "wL:v", // [low] undocumented NVX; GPU VA assumed uint64
        "nvnMemoryPoolBuilderSetStorage" => "www:v", // (mpb, void *memory, size_t size)
        "nvnMemoryPoolFinalize" => "w:v",
        "nvnMemoryPoolFlushMappedRange" => "www:v", // (pool, ptrdiff_t offset, size_t size)
        "nvnMemoryPoolGetBlockLinearAddressNVX" => "w:L", // [low] undocumented NVX; GPU VA assumed uint64
        "nvnMemoryPoolGetBufferAddress" => "w:L", // NVNbufferAddress
        "nvnMemoryPoolGetFlags" => "w:w",
        "nvnMemoryPoolGetNativeHandleNVX" => "w:w", // [low] undocumented NVX; NvRm handle assumed 32-bit
        "nvnMemoryPoolGetSize" => "w:w", // size_t
        "nvnMemoryPoolGetSpecialAddressNVX" => "w:L", // [low] undocumented NVX; GPU VA assumed uint64
        "nvnMemoryPoolInitialize" => "ww:w",
        "nvnMemoryPoolInvalidateMappedRange" => "www:v", // (pool, ptrdiff_t offset, size_t size)
        "nvnMemoryPoolMap" => "w:w", // void*
        "nvnMemoryPoolMapVirtual" => "www:w", // (pool, count, const NVNmappingRequest*) -> NVNboolean
        "nvnMemoryPoolSetDebugLabel" => "ww:v",
        "nvnMultisampleStateGetAlphaToCoverageDither" => "w:w",
        "nvnMultisampleStateGetAlphaToCoverageEnable" => "w:w",
        "nvnMultisampleStateGetCoverageModulationMode" => "w:w",
        "nvnMultisampleStateGetCoverageToColorEnable" => "w:w",
        "nvnMultisampleStateGetCoverageToColorOutput" => "w:w",
        "nvnMultisampleStateGetMultisampleEnable" => "w:w",
        "nvnMultisampleStateGetRasterSamples" => "w:w",
        "nvnMultisampleStateGetSampleLocationsEnable" => "w:w",
        "nvnMultisampleStateGetSampleLocationsGrid" => "www:v", // (ms, int *width, int *height)
        "nvnMultisampleStateGetSampleLocationsGridEnable" => "w:w",
        "nvnMultisampleStateGetSamples" => "w:w",
        "nvnMultisampleStateSetAlphaToCoverageDither" => "ww:v",
        "nvnMultisampleStateSetAlphaToCoverageEnable" => "ww:v",
        "nvnMultisampleStateSetCoverageModulationMode" => "ww:v",
        "nvnMultisampleStateSetCoverageToColorEnable" => "ww:v",
        "nvnMultisampleStateSetCoverageToColorOutput" => "ww:v",
        "nvnMultisampleStateSetDefaults" => "w:v",
        "nvnMultisampleStateSetMultisampleEnable" => "ww:v",
        "nvnMultisampleStateSetRasterSamples" => "ww:v",
        "nvnMultisampleStateSetSampleLocations" => "wwww:v", // (ms, start, count, const float*)
        "nvnMultisampleStateSetSampleLocationsEnable" => "ww:v",
        "nvnMultisampleStateSetSampleLocationsGridEnable" => "ww:v",
        "nvnMultisampleStateSetSamples" => "ww:v",
        "nvnPolygonStateGetCullFace" => "w:w",
        "nvnPolygonStateGetFrontFace" => "w:w",
        "nvnPolygonStateGetPolygonMode" => "w:w",
        "nvnPolygonStateGetPolygonOffsetEnables" => "w:w",
        "nvnPolygonStateSetCullFace" => "ww:v",
        "nvnPolygonStateSetDefaults" => "w:v",
        "nvnPolygonStateSetFrontFace" => "ww:v",
        "nvnPolygonStateSetPolygonMode" => "ww:v",
        "nvnPolygonStateSetPolygonOffsetEnables" => "ww:v",
        "nvnProgramFinalize" => "w:v",
        "nvnProgramInitialize" => "ww:w",
        "nvnProgramSetDebugLabel" => "ww:v",
        "nvnProgramSetSampleShading" => "ww:v",
        "nvnProgramSetShaders" => "www:w", // (prog, count, const NVNshaderData*) -> NVNboolean
        "nvnProgramSetShadersExt" => "www:w", // (prog, count, const NVNshaderDataExt*) -> NVNboolean
        "nvnProgramSetSubroutineLinkage" => "www:w", // (prog, count, const NVNsubroutineLinkageMapPtr*) -> NVNboolean
        "nvnQueueAcquireTexture" => "www:w", // (queue, window, int *index) -> result
        "nvnQueueBuilderGetCommandFlushThreshold" => "w:w", // size_t
        "nvnQueueBuilderGetCommandMemorySize" => "w:w", // size_t
        "nvnQueueBuilderGetComputeMemorySize" => "w:w", // size_t
        "nvnQueueBuilderGetControlMemorySize" => "w:w", // size_t
        "nvnQueueBuilderGetDevice" => "w:w",
        "nvnQueueBuilderGetFlags" => "w:w",
        "nvnQueueBuilderGetMemory" => "w:w", // void*
        "nvnQueueBuilderGetMemorySize" => "w:w", // size_t
        "nvnQueueBuilderGetQueueMemorySize" => "w:w", // size_t
        "nvnQueueBuilderGetQueuePriority" => "w:w",
        "nvnQueueBuilderSetCommandFlushThreshold" => "ww:v", // size_t
        "nvnQueueBuilderSetCommandMemorySize" => "ww:v", // size_t
        "nvnQueueBuilderSetComputeMemorySize" => "ww:v", // size_t
        "nvnQueueBuilderSetControlMemorySize" => "ww:v", // size_t
        "nvnQueueBuilderSetDefaults" => "w:v",
        "nvnQueueBuilderSetDevice" => "ww:v",
        "nvnQueueBuilderSetFlags" => "ww:v",
        "nvnQueueBuilderSetQueueMemory" => "www:v", // (qb, void *memory, size_t size)
        "nvnQueueBuilderSetQueuePriority" => "ww:v",
        "nvnQueueFenceSync" => "wwww:v", // (queue, sync, condition, flags)
        "nvnQueueFinalize" => "w:v",
        "nvnQueueFinish" => "w:v",
        "nvnQueueFlush" => "w:v",
        "nvnQueueGetError" => "ww:w", // (queue, NVNqueueErrorInfo*) -> result
        "nvnQueueGetTotalCommandMemoryUsed" => "w:w", // size_t
        "nvnQueueGetTotalComputeMemoryUsed" => "w:w", // size_t
        "nvnQueueGetTotalControlMemoryUsed" => "w:w", // size_t
        "nvnQueueInitialize" => "ww:w",
        "nvnQueuePresentTexture" => "www:v", // (queue, window, int index)
        "nvnQueueResetMemoryUsageCounts" => "w:v",
        "nvnQueueSetDebugLabel" => "ww:v",
        "nvnQueueSetTimeoutNVX" => "wL:v", // [low] undocumented NVX; guessed (queue, uint64 timeout ns)
        "nvnQueueSetTimesliceNVX" => "ww:v", // [low] undocumented NVX; guessed (queue, int timeslice)
        "nvnQueueSubmitCommands" => "www:v", // (queue, count, const NVNcommandHandle*)
        "nvnQueueWaitSync" => "ww:w", // (queue, const NVNsync*); handler returns 1 (NVNboolean); w is safe even if void
        "nvnSamplerBuilderGetBorderColor" => "ww:v", // (sb, float*)
        "nvnSamplerBuilderGetBorderColori" => "ww:v",
        "nvnSamplerBuilderGetBorderColorui" => "ww:v",
        "nvnSamplerBuilderGetCompare" => "www:v", // (sb, *mode, *func)
        "nvnSamplerBuilderGetDevice" => "w:w",
        "nvnSamplerBuilderGetLodBias" => "w:f",
        "nvnSamplerBuilderGetLodClamp" => "www:v", // (sb, float *min, float *max)
        "nvnSamplerBuilderGetLodSnap" => "w:f", // [medium] handler returns the float in s0
        "nvnSamplerBuilderGetMaxAnisotropy" => "w:f",
        "nvnSamplerBuilderGetMinMagFilter" => "www:v", // (sb, *min, *mag)
        "nvnSamplerBuilderGetReductionFilter" => "w:w",
        "nvnSamplerBuilderGetWrapMode" => "wwww:v", // (sb, *s, *t, *r)
        "nvnSamplerBuilderSetBorderColor" => "ww:v", // (sb, const float*)
        "nvnSamplerBuilderSetBorderColori" => "ww:v",
        "nvnSamplerBuilderSetBorderColorui" => "ww:v",
        "nvnSamplerBuilderSetCompare" => "www:v",
        "nvnSamplerBuilderSetDefaults" => "w:v",
        "nvnSamplerBuilderSetDevice" => "ww:v",
        "nvnSamplerBuilderSetLodBias" => "wf:v",
        "nvnSamplerBuilderSetLodClamp" => "wff:v",
        "nvnSamplerBuilderSetLodSnap" => "wf:v",
        "nvnSamplerBuilderSetMaxAnisotropy" => "wf:v",
        "nvnSamplerBuilderSetMinMagFilter" => "www:v",
        "nvnSamplerBuilderSetReductionFilter" => "ww:v",
        "nvnSamplerBuilderSetWrapMode" => "wwww:v",
        "nvnSamplerCompare" => "ww:w",
        "nvnSamplerFinalize" => "w:v",
        "nvnSamplerGetBorderColor" => "ww:v",
        "nvnSamplerGetBorderColori" => "ww:v",
        "nvnSamplerGetBorderColorui" => "ww:v",
        "nvnSamplerGetCompare" => "www:v",
        "nvnSamplerGetDebugID" => "w:L", // [medium] uint64_t debug id
        "nvnSamplerGetLodBias" => "w:f",
        "nvnSamplerGetLodClamp" => "www:v",
        "nvnSamplerGetMaxAnisotropy" => "w:f",
        "nvnSamplerGetMinMagFilter" => "www:v",
        "nvnSamplerGetReductionFilter" => "w:w",
        "nvnSamplerGetWrapMode" => "wwww:v",
        "nvnSamplerInitialize" => "ww:w",
        "nvnSamplerPoolFinalize" => "w:v",
        "nvnSamplerPoolGetMemoryOffset" => "w:w", // ptrdiff_t
        "nvnSamplerPoolGetMemoryPool" => "w:w",
        "nvnSamplerPoolGetSize" => "w:w", // int descriptors
        "nvnSamplerPoolInitialize" => "wwww:w", // (pool, mempool, ptrdiff_t offset, int count) -> NVNboolean
        "nvnSamplerPoolRegisterSampler" => "www:v", // (pool, int id, const NVNsampler*)
        "nvnSamplerPoolRegisterSamplerBuilder" => "www:v", // (pool, int id, const NVNsamplerBuilder*)
        "nvnSamplerPoolSetDebugLabel" => "ww:v",
        "nvnSamplerSetDebugLabel" => "ww:v",
        "nvnSetExternalDebuggerEnabledNVX" => "w:v", // [low] undocumented; guessed (NVNboolean)
        "nvnSetGLInteropNVX" => "w:v", // [low] undocumented; guessed one word
        "nvnSyncCreateGLSync" => "w:L", // [medium] returns the GL sync as uint64_t
        "nvnSyncFinalize" => "w:v",
        "nvnSyncGetNvRmSyncNVX" => "ww:w", // [low] undocumented NVX; guessed (sync, out*)
        "nvnSyncGetSyncpointsCountNVX" => "w:w", // [low] undocumented NVX; guessed (sync) -> int
        "nvnSyncGetSyncpointsNVX" => "www:w", // [low] undocumented NVX; guessed (sync, out*, count)
        "nvnSyncInitialize" => "ww:w",
        "nvnSyncInitializeFromFencedGLSync" => "wwww:w", // [medium] (sync, dev, const void *glSync, NVNsyncWaitResult*) -> NVNboolean
        "nvnSyncInitializeFromNvRmSyncNVX" => "www:w", // [low] undocumented NVX; guessed (sync, dev, nvrmsync*)
        "nvnSyncSetDebugLabel" => "ww:v",
        "nvnSyncSetSyncpointsNVX" => "www:v", // [low] undocumented NVX; guessed (sync, const*, count)
        "nvnSyncWait" => "wL:w", // (sync, uint64_t timeoutNs) -> NVNsyncWaitResult; the timeout is the 64-bit one
        "nvnTextureBuilderGetDepth" => "w:w",
        "nvnTextureBuilderGetDepthStencilMode" => "w:w",
        "nvnTextureBuilderGetDevice" => "w:w",
        "nvnTextureBuilderGetFlags" => "w:w",
        "nvnTextureBuilderGetFormat" => "w:w",
        "nvnTextureBuilderGetGLTextureName" => "w:w",
        "nvnTextureBuilderGetHeight" => "w:w",
        "nvnTextureBuilderGetLevels" => "w:w",
        "nvnTextureBuilderGetMemoryOffset" => "w:w", // ptrdiff_t
        "nvnTextureBuilderGetMemoryPool" => "w:w",
        "nvnTextureBuilderGetPackagedTextureData" => "w:w", // const void*
        "nvnTextureBuilderGetPackagedTextureLayout" => "ww:w", // [medium] (tb, NVNpackagedTextureLayout*); return kind unsure, w safe
        "nvnTextureBuilderGetRawStorageClass" => "w:w",
        "nvnTextureBuilderGetSamples" => "w:w",
        "nvnTextureBuilderGetSparseTileLayout" => "ww:w", // [medium] (tb, NVNtextureSparseTileLayout*); return kind unsure, w safe
        "nvnTextureBuilderGetStorageAlignment" => "w:w", // size_t
        "nvnTextureBuilderGetStorageClass" => "w:w",
        "nvnTextureBuilderGetStorageSize" => "w:w", // size_t
        "nvnTextureBuilderGetStride" => "w:w", // ptrdiff_t
        "nvnTextureBuilderGetSwizzle" => "wwwww:v", // (tb, *r, *g, *b, *a)
        "nvnTextureBuilderGetTarget" => "w:w",
        "nvnTextureBuilderGetWidth" => "w:w",
        "nvnTextureBuilderGetZCullStorageSize" => "w:w", // size_t
        "nvnTextureBuilderSetDefaults" => "w:v",
        "nvnTextureBuilderSetDepth" => "ww:v",
        "nvnTextureBuilderSetDepthStencilMode" => "ww:v",
        "nvnTextureBuilderSetDevice" => "ww:v",
        "nvnTextureBuilderSetFlags" => "ww:v",
        "nvnTextureBuilderSetFormat" => "ww:v",
        "nvnTextureBuilderSetGLTextureName" => "ww:v",
        "nvnTextureBuilderSetHeight" => "ww:v",
        "nvnTextureBuilderSetLevels" => "ww:v",
        "nvnTextureBuilderSetPackagedTextureData" => "ww:v",
        "nvnTextureBuilderSetPackagedTextureLayout" => "ww:v",
        "nvnTextureBuilderSetSamples" => "ww:v",
        "nvnTextureBuilderSetSize1D" => "ww:v",
        "nvnTextureBuilderSetSize2D" => "www:v",
        "nvnTextureBuilderSetSize3D" => "wwww:v",
        "nvnTextureBuilderSetStorage" => "www:v", // (tb, pool, ptrdiff_t offset)
        "nvnTextureBuilderSetStride" => "ww:v", // ptrdiff_t
        "nvnTextureBuilderSetSwizzle" => "wwwww:v",
        "nvnTextureBuilderSetTarget" => "ww:v",
        "nvnTextureBuilderSetWidth" => "ww:v",
        "nvnTextureCompare" => "ww:w",
        "nvnTextureFinalize" => "w:v",
        "nvnTextureFlushTexels" => "www:v", // (tex, view, region)
        "nvnTextureGetDebugID" => "w:L", // [medium] uint64_t debug id
        "nvnTextureGetDepth" => "w:w",
        "nvnTextureGetDepthStencilMode" => "w:w",
        "nvnTextureGetFlags" => "w:w",
        "nvnTextureGetFormat" => "w:w",
        "nvnTextureGetHeight" => "w:w",
        "nvnTextureGetLevels" => "w:w",
        "nvnTextureGetMemoryOffset" => "w:w", // ptrdiff_t
        "nvnTextureGetMemoryPool" => "w:w",
        "nvnTextureGetNvRmSurfaceNVX" => "ww:w", // [low] undocumented NVX; guessed (tex, out*)
        "nvnTextureGetRawStorageClass" => "w:w",
        "nvnTextureGetSamples" => "w:w",
        "nvnTextureGetSparseTileLayout" => "ww:w", // [medium] (tex, NVNtextureSparseTileLayout*); w safe
        "nvnTextureGetStorageClass" => "w:w",
        "nvnTextureGetStorageSize" => "w:w", // size_t
        "nvnTextureGetStride" => "w:w", // ptrdiff_t
        "nvnTextureGetSwizzle" => "wwwww:v",
        "nvnTextureGetTarget" => "w:w",
        "nvnTextureGetTextureAddress" => "w:L", // NVNtextureAddress (uint64)
        "nvnTextureGetViewOffset" => "ww:w", // (tex, view) -> ptrdiff_t
        "nvnTextureGetWidth" => "w:w",
        "nvnTextureGetZCullStorageSize" => "w:w", // size_t
        "nvnTextureInitialize" => "ww:w",
        "nvnTextureInvalidateTexels" => "www:v",
        "nvnTexturePoolFinalize" => "w:v",
        "nvnTexturePoolGetMemoryOffset" => "w:w", // ptrdiff_t
        "nvnTexturePoolGetMemoryPool" => "w:w",
        "nvnTexturePoolGetSize" => "w:w", // int descriptors
        "nvnTexturePoolInitialize" => "wwww:w", // (pool, mempool, ptrdiff_t offset, int count) -> NVNboolean
        "nvnTexturePoolRegisterImage" => "wwww:v", // (pool, int id, tex, view)
        "nvnTexturePoolRegisterTexture" => "wwww:v", // (pool, int id, tex, view)
        "nvnTexturePoolSetDebugLabel" => "ww:v",
        "nvnTextureReadTexels" => "wwww:v", // (tex, view, region, void*)
        "nvnTextureReadTexelsStrided" => "wwwwww:v", // (tex, view, region, void*, ptrdiff_t row, ptrdiff_t image)
        "nvnTextureSetDebugLabel" => "ww:v",
        "nvnTextureViewCompare" => "ww:w",
        "nvnTextureViewGetDepthStencilMode" => "ww:w", // (view, *mode) -> NVNboolean
        "nvnTextureViewGetFormat" => "ww:w",
        "nvnTextureViewGetLayers" => "www:w", // (view, *min, *num) -> NVNboolean
        "nvnTextureViewGetLevels" => "www:w",
        "nvnTextureViewGetSwizzle" => "wwwww:w",
        "nvnTextureViewGetTarget" => "ww:w",
        "nvnTextureViewSetDefaults" => "w:v",
        "nvnTextureViewSetDepthStencilMode" => "ww:v",
        "nvnTextureViewSetFormat" => "ww:v",
        "nvnTextureViewSetLayers" => "www:v",
        "nvnTextureViewSetLevels" => "www:v",
        "nvnTextureViewSetSwizzle" => "wwwww:v",
        "nvnTextureViewSetTarget" => "ww:v",
        "nvnTextureWriteTexels" => "wwww:v",
        "nvnTextureWriteTexelsStrided" => "wwwwww:v",
        "nvnVertexAttribStateGetFormat" => "www:v", // (vas, NVNformat*, ptrdiff_t *relativeOffset)
        "nvnVertexAttribStateGetStreamIndex" => "w:w",
        "nvnVertexAttribStateSetDefaults" => "w:v",
        "nvnVertexAttribStateSetFormat" => "www:v", // (vas, NVNformat, ptrdiff_t relativeOffset)
        "nvnVertexAttribStateSetStreamIndex" => "ww:v",
        "nvnVertexStreamStateGetDivisor" => "w:w",
        "nvnVertexStreamStateGetStride" => "w:w", // ptrdiff_t
        "nvnVertexStreamStateSetDefaults" => "w:v",
        "nvnVertexStreamStateSetDivisor" => "ww:v",
        "nvnVertexStreamStateSetStride" => "ww:v", // ptrdiff_t
        "nvnWindowAcquireTexture" => "www:w", // (window, NVNsync*, int *index) -> result
        "nvnWindowBuilderGetDevice" => "w:w",
        "nvnWindowBuilderGetNativeWindow" => "w:w",
        "nvnWindowBuilderGetNumActiveTextures" => "w:w",
        "nvnWindowBuilderGetNumTextures" => "w:w",
        "nvnWindowBuilderGetPresentInterval" => "w:w",
        "nvnWindowBuilderGetTexture" => "ww:w", // (wb, index) -> const NVNtexture*
        "nvnWindowBuilderSetDefaults" => "w:v",
        "nvnWindowBuilderSetDevice" => "ww:v",
        "nvnWindowBuilderSetNativeWindow" => "ww:v",
        "nvnWindowBuilderSetNumActiveTextures" => "ww:v",
        "nvnWindowBuilderSetPresentInterval" => "ww:v",
        "nvnWindowBuilderSetTextures" => "www:v", // (wb, count, NVNtexture *const*)
        "nvnWindowFinalize" => "w:v",
        "nvnWindowGetCrop" => "ww:v", // (window, NVNrectangle*)
        "nvnWindowGetNativeWindow" => "w:w",
        "nvnWindowGetNumActiveTextures" => "w:w",
        "nvnWindowGetNumTextures" => "w:w",
        "nvnWindowGetPresentInterval" => "w:w",
        "nvnWindowInitialize" => "ww:w",
        "nvnWindowSetCrop" => "wwwww:v", // (window, x, y, w, h)
        "nvnWindowSetDebugLabel" => "ww:v",
        "nvnWindowSetNumActiveTextures" => "ww:v",
        "nvnWindowSetPresentInterval" => "ww:v",
        _ => return None,
    })
}

/// The argument part of `name`'s signature in abi32's encoding (`l` for a
/// 64-bit integer), when it needs one: only procs with a 64-bit or double
/// argument do (abi32 takes every other argument as a word or a single).
pub fn abi_args(name: &str) -> Option<String> {
    let args = signature(name)?.split(':').next()?;
    args.contains(['L', 'd']).then(|| args.replace('L', "l"))
}

#[cfg(test)]
mod tests {
    use super::signature;

    /// abi32's own NVN entries agree with this table.
    #[test]
    fn agrees_with_the_abi_table() {
        for (name, sig) in crate::abi32::BUILTIN.iter().filter(|(n, _)| n.starts_with("nvn")) {
            assert_eq!(super::abi_args(name).as_deref(), Some(*sig), "{name}");
        }
        assert_eq!(super::abi_args("nvnCommandBufferBeginTransformFeedback").as_deref(), Some("wl"));
        assert_eq!(super::abi_args("nvnCommandBufferSetDepthBounds"), None);
        assert_eq!(super::abi_args("nvnDeviceGetProcAddress"), None);
        // Every converted signature parses in abi32.
        for n in NAMES {
            if let Some(s) = super::abi_args(n) {
                crate::abi32::Layout::of(&s).unwrap_or_else(|e| panic!("{n}: {e}"));
            }
        }
    }

    const NAMES: &[&str] = &[
        "nvnBlendStateGetAdvancedMode",
        "nvnBlendStateGetAdvancedNormalizedDst",
        "nvnBlendStateGetAdvancedOverlap",
        "nvnBlendStateGetAdvancedPremultipliedSrc",
        "nvnBlendStateGetBlendEquation",
        "nvnBlendStateGetBlendFunc",
        "nvnBlendStateGetBlendTarget",
        "nvnBlendStateSetAdvancedMode",
        "nvnBlendStateSetAdvancedNormalizedDst",
        "nvnBlendStateSetAdvancedOverlap",
        "nvnBlendStateSetAdvancedPremultipliedSrc",
        "nvnBlendStateSetBlendEquation",
        "nvnBlendStateSetBlendFunc",
        "nvnBlendStateSetBlendTarget",
        "nvnBlendStateSetDefaults",
        "nvnBootstrapLoader",
        "nvnBootstrapLoaderInternal",
        "nvnBufferBuilderGetDevice",
        "nvnBufferBuilderGetMemoryOffset",
        "nvnBufferBuilderGetMemoryPool",
        "nvnBufferBuilderGetSize",
        "nvnBufferBuilderSetDefaults",
        "nvnBufferBuilderSetDevice",
        "nvnBufferBuilderSetStorage",
        "nvnBufferFinalize",
        "nvnBufferFlushMappedRange",
        "nvnBufferGetAddress",
        "nvnBufferGetDebugID",
        "nvnBufferGetMemoryOffset",
        "nvnBufferGetMemoryPool",
        "nvnBufferGetSize",
        "nvnBufferInitialize",
        "nvnBufferInvalidateMappedRange",
        "nvnBufferMap",
        "nvnBufferSetDebugLabel",
        "nvnCUDAInteropFunction",
        "nvnChannelMaskStateGetChannelMask",
        "nvnChannelMaskStateSetChannelMask",
        "nvnChannelMaskStateSetDefaults",
        "nvnColorStateGetAlphaTest",
        "nvnColorStateGetBlendEnable",
        "nvnColorStateGetLogicOp",
        "nvnColorStateSetAlphaTest",
        "nvnColorStateSetBlendEnable",
        "nvnColorStateSetDefaults",
        "nvnColorStateSetLogicOp",
        "nvnCommandBufferAddCommandMemory",
        "nvnCommandBufferAddControlMemory",
        "nvnCommandBufferBarrier",
        "nvnCommandBufferBeginRecording",
        "nvnCommandBufferBeginTransformFeedback",
        "nvnCommandBufferBindBlendState",
        "nvnCommandBufferBindChannelMaskState",
        "nvnCommandBufferBindColorState",
        "nvnCommandBufferBindCoverageModulationTable",
        "nvnCommandBufferBindDepthStencilState",
        "nvnCommandBufferBindImage",
        "nvnCommandBufferBindImages",
        "nvnCommandBufferBindMultisampleState",
        "nvnCommandBufferBindPolygonState",
        "nvnCommandBufferBindProgram",
        "nvnCommandBufferBindSeparateSampler",
        "nvnCommandBufferBindSeparateSamplers",
        "nvnCommandBufferBindSeparateTexture",
        "nvnCommandBufferBindSeparateTextures",
        "nvnCommandBufferBindStorageBuffer",
        "nvnCommandBufferBindStorageBuffers",
        "nvnCommandBufferBindTexture",
        "nvnCommandBufferBindTextures",
        "nvnCommandBufferBindTransformFeedbackBuffer",
        "nvnCommandBufferBindTransformFeedbackBuffers",
        "nvnCommandBufferBindUniformBuffer",
        "nvnCommandBufferBindUniformBuffers",
        "nvnCommandBufferBindVertexAttribState",
        "nvnCommandBufferBindVertexBuffer",
        "nvnCommandBufferBindVertexBuffers",
        "nvnCommandBufferBindVertexStreamState",
        "nvnCommandBufferCallCommands",
        "nvnCommandBufferClearBuffer",
        "nvnCommandBufferClearColor",
        "nvnCommandBufferClearColori",
        "nvnCommandBufferClearColorui",
        "nvnCommandBufferClearDepthStencil",
        "nvnCommandBufferClearTexture",
        "nvnCommandBufferClearTexturei",
        "nvnCommandBufferClearTextureui",
        "nvnCommandBufferCopyBufferToBuffer",
        "nvnCommandBufferCopyBufferToTexture",
        "nvnCommandBufferCopyCommands",
        "nvnCommandBufferCopyTextureToBuffer",
        "nvnCommandBufferCopyTextureToTexture",
        "nvnCommandBufferCopyTextureToTextureWithCopyEngineNVX",
        "nvnCommandBufferDiscardColor",
        "nvnCommandBufferDiscardDepthStencil",
        "nvnCommandBufferDispatchCompute",
        "nvnCommandBufferDispatchComputeIndirect",
        "nvnCommandBufferDownsample",
        "nvnCommandBufferDownsampleTextureView",
        "nvnCommandBufferDrawArrays",
        "nvnCommandBufferDrawArraysIndirect",
        "nvnCommandBufferDrawArraysInstanced",
        "nvnCommandBufferDrawElements",
        "nvnCommandBufferDrawElementsBaseVertex",
        "nvnCommandBufferDrawElementsIndirect",
        "nvnCommandBufferDrawElementsInstanced",
        "nvnCommandBufferDrawTexture",
        "nvnCommandBufferDrawTransformFeedback",
        "nvnCommandBufferEndRecording",
        "nvnCommandBufferEndTransformFeedback",
        "nvnCommandBufferFenceSync",
        "nvnCommandBufferFinalize",
        "nvnCommandBufferGetCommandMemoryFree",
        "nvnCommandBufferGetCommandMemorySize",
        "nvnCommandBufferGetCommandMemoryUsed",
        "nvnCommandBufferGetControlMemoryFree",
        "nvnCommandBufferGetControlMemorySize",
        "nvnCommandBufferGetControlMemoryUsed",
        "nvnCommandBufferGetCopyImageStride",
        "nvnCommandBufferGetCopyRowStride",
        "nvnCommandBufferGetMemoryCallback",
        "nvnCommandBufferGetMemoryCallbackData",
        "nvnCommandBufferInitialize",
        "nvnCommandBufferInsertDebugMarker",
        "nvnCommandBufferInsertDebugMarkerDynamic",
        "nvnCommandBufferInsertDebugMarkerStatic",
        "nvnCommandBufferIsRecording",
        "nvnCommandBufferMultiDrawArraysIndirectCount",
        "nvnCommandBufferMultiDrawElementsIndirectCount",
        "nvnCommandBufferPauseTransformFeedback",
        "nvnCommandBufferPopDebugGroup",
        "nvnCommandBufferPopDebugGroupId",
        "nvnCommandBufferPushDebugGroup",
        "nvnCommandBufferPushDebugGroupDynamic",
        "nvnCommandBufferPushDebugGroupStatic",
        "nvnCommandBufferReportCounter",
        "nvnCommandBufferReportValue",
        "nvnCommandBufferResetCounter",
        "nvnCommandBufferResolveDepthBuffer",
        "nvnCommandBufferRestoreZCullData",
        "nvnCommandBufferResumeTransformFeedback",
        "nvnCommandBufferSaveZCullData",
        "nvnCommandBufferSetAlphaRef",
        "nvnCommandBufferSetBlendColor",
        "nvnCommandBufferSetColorReductionEnable",
        "nvnCommandBufferSetColorReductionThresholds",
        "nvnCommandBufferSetCommandMemoryCallbackEnabled",
        "nvnCommandBufferSetConservativeRasterDilate",
        "nvnCommandBufferSetConservativeRasterEnable",
        "nvnCommandBufferSetCopyImageStride",
        "nvnCommandBufferSetCopyRowStride",
        "nvnCommandBufferSetDebugLabel",
        "nvnCommandBufferSetDepthBounds",
        "nvnCommandBufferSetDepthClamp",
        "nvnCommandBufferSetDepthRange",
        "nvnCommandBufferSetDepthRanges",
        "nvnCommandBufferSetInnerTessellationLevels",
        "nvnCommandBufferSetLineWidth",
        "nvnCommandBufferSetMemoryCallback",
        "nvnCommandBufferSetMemoryCallbackData",
        "nvnCommandBufferSetOuterTessellationLevels",
        "nvnCommandBufferSetPatchSize",
        "nvnCommandBufferSetPointSize",
        "nvnCommandBufferSetPolygonOffsetClamp",
        "nvnCommandBufferSetPrimitiveRestart",
        "nvnCommandBufferSetProgramSubroutines",
        "nvnCommandBufferSetRasterizerDiscard",
        "nvnCommandBufferSetRenderEnable",
        "nvnCommandBufferSetRenderEnableConditional",
        "nvnCommandBufferSetRenderTargets",
        "nvnCommandBufferSetSampleMask",
        "nvnCommandBufferSetSamplerPool",
        "nvnCommandBufferSetScissor",
        "nvnCommandBufferSetScissors",
        "nvnCommandBufferSetShaderScratchMemory",
        "nvnCommandBufferSetStencilCullCriteria",
        "nvnCommandBufferSetStencilMask",
        "nvnCommandBufferSetStencilRef",
        "nvnCommandBufferSetStencilValueMask",
        "nvnCommandBufferSetSubpixelPrecisionBias",
        "nvnCommandBufferSetTexturePool",
        "nvnCommandBufferSetTiledCacheAction",
        "nvnCommandBufferSetTiledCacheTileSize",
        "nvnCommandBufferSetViewport",
        "nvnCommandBufferSetViewportSwizzles",
        "nvnCommandBufferSetViewports",
        "nvnCommandBufferSignalEvent",
        "nvnCommandBufferTiledDownsample",
        "nvnCommandBufferTiledDownsampleTextureView",
        "nvnCommandBufferUpdateUniformBuffer",
        "nvnCommandBufferWaitEvent",
        "nvnCommandBufferWaitSync",
        "nvnDepthStencilStateGetDepthFunc",
        "nvnDepthStencilStateGetDepthTestEnable",
        "nvnDepthStencilStateGetDepthWriteEnable",
        "nvnDepthStencilStateGetStencilFunc",
        "nvnDepthStencilStateGetStencilOp",
        "nvnDepthStencilStateGetStencilTestEnable",
        "nvnDepthStencilStateSetDefaults",
        "nvnDepthStencilStateSetDepthFunc",
        "nvnDepthStencilStateSetDepthTestEnable",
        "nvnDepthStencilStateSetDepthWriteEnable",
        "nvnDepthStencilStateSetStencilFunc",
        "nvnDepthStencilStateSetStencilOp",
        "nvnDepthStencilStateSetStencilTestEnable",
        "nvnDeviceApplyDeferredFinalizes",
        "nvnDeviceBuilderGetFlags",
        "nvnDeviceBuilderGetReservedAddressRangesNVX",
        "nvnDeviceBuilderSetDefaults",
        "nvnDeviceBuilderSetFlags",
        "nvnDeviceBuilderSetReservedAddressRangesNVX",
        "nvnDeviceFinalize",
        "nvnDeviceFinalizeCommandHandle",
        "nvnDeviceGenerateDebugDomainId",
        "nvnDeviceGetCurrentTimestampInNanoseconds",
        "nvnDeviceGetDepthMode",
        "nvnDeviceGetImageHandle",
        "nvnDeviceGetInteger",
        "nvnDeviceGetProcAddress",
        "nvnDeviceGetSeparateSamplerHandle",
        "nvnDeviceGetSeparateTextureHandle",
        "nvnDeviceGetTexelFetchHandle",
        "nvnDeviceGetTextureHandle",
        "nvnDeviceGetTimestampInNanoseconds",
        "nvnDeviceGetWindowOriginMode",
        "nvnDeviceInitialize",
        "nvnDeviceInstallDebugCallback",
        "nvnDeviceIsExternalDebuggerAttached",
        "nvnDeviceRegisterFastClearColor",
        "nvnDeviceRegisterFastClearColori",
        "nvnDeviceRegisterFastClearColorui",
        "nvnDeviceRegisterFastClearDepth",
        "nvnDeviceSetDebugLabel",
        "nvnDeviceSetDepthMode",
        "nvnDeviceSetIntermediateShaderCache",
        "nvnDeviceSetWindowOriginMode",
        "nvnDeviceWalkDebugDatabase",
        "nvnDevtoolsBootstrap",
        "nvnEventBuilderGetStorage",
        "nvnEventBuilderSetDefaults",
        "nvnEventBuilderSetStorage",
        "nvnEventFinalize",
        "nvnEventGetValue",
        "nvnEventInitialize",
        "nvnEventSignal",
        "nvnMemoryPoolBuilderGetDevice",
        "nvnMemoryPoolBuilderGetFlags",
        "nvnMemoryPoolBuilderGetMemory",
        "nvnMemoryPoolBuilderGetNativeHandleNVX",
        "nvnMemoryPoolBuilderGetReservedAddressesNVX",
        "nvnMemoryPoolBuilderGetSize",
        "nvnMemoryPoolBuilderSetBlockLinearAddressNVX",
        "nvnMemoryPoolBuilderSetDefaults",
        "nvnMemoryPoolBuilderSetDevice",
        "nvnMemoryPoolBuilderSetFlags",
        "nvnMemoryPoolBuilderSetNativeHandleNVX",
        "nvnMemoryPoolBuilderSetPitchAddressNVX",
        "nvnMemoryPoolBuilderSetSpecialAddressNVX",
        "nvnMemoryPoolBuilderSetStorage",
        "nvnMemoryPoolFinalize",
        "nvnMemoryPoolFlushMappedRange",
        "nvnMemoryPoolGetBlockLinearAddressNVX",
        "nvnMemoryPoolGetBufferAddress",
        "nvnMemoryPoolGetFlags",
        "nvnMemoryPoolGetNativeHandleNVX",
        "nvnMemoryPoolGetSize",
        "nvnMemoryPoolGetSpecialAddressNVX",
        "nvnMemoryPoolInitialize",
        "nvnMemoryPoolInvalidateMappedRange",
        "nvnMemoryPoolMap",
        "nvnMemoryPoolMapVirtual",
        "nvnMemoryPoolSetDebugLabel",
        "nvnMultisampleStateGetAlphaToCoverageDither",
        "nvnMultisampleStateGetAlphaToCoverageEnable",
        "nvnMultisampleStateGetCoverageModulationMode",
        "nvnMultisampleStateGetCoverageToColorEnable",
        "nvnMultisampleStateGetCoverageToColorOutput",
        "nvnMultisampleStateGetMultisampleEnable",
        "nvnMultisampleStateGetRasterSamples",
        "nvnMultisampleStateGetSampleLocationsEnable",
        "nvnMultisampleStateGetSampleLocationsGrid",
        "nvnMultisampleStateGetSampleLocationsGridEnable",
        "nvnMultisampleStateGetSamples",
        "nvnMultisampleStateSetAlphaToCoverageDither",
        "nvnMultisampleStateSetAlphaToCoverageEnable",
        "nvnMultisampleStateSetCoverageModulationMode",
        "nvnMultisampleStateSetCoverageToColorEnable",
        "nvnMultisampleStateSetCoverageToColorOutput",
        "nvnMultisampleStateSetDefaults",
        "nvnMultisampleStateSetMultisampleEnable",
        "nvnMultisampleStateSetRasterSamples",
        "nvnMultisampleStateSetSampleLocations",
        "nvnMultisampleStateSetSampleLocationsEnable",
        "nvnMultisampleStateSetSampleLocationsGridEnable",
        "nvnMultisampleStateSetSamples",
        "nvnPolygonStateGetCullFace",
        "nvnPolygonStateGetFrontFace",
        "nvnPolygonStateGetPolygonMode",
        "nvnPolygonStateGetPolygonOffsetEnables",
        "nvnPolygonStateSetCullFace",
        "nvnPolygonStateSetDefaults",
        "nvnPolygonStateSetFrontFace",
        "nvnPolygonStateSetPolygonMode",
        "nvnPolygonStateSetPolygonOffsetEnables",
        "nvnProgramFinalize",
        "nvnProgramInitialize",
        "nvnProgramSetDebugLabel",
        "nvnProgramSetSampleShading",
        "nvnProgramSetShaders",
        "nvnProgramSetShadersExt",
        "nvnProgramSetSubroutineLinkage",
        "nvnQueueAcquireTexture",
        "nvnQueueBuilderGetCommandFlushThreshold",
        "nvnQueueBuilderGetCommandMemorySize",
        "nvnQueueBuilderGetComputeMemorySize",
        "nvnQueueBuilderGetControlMemorySize",
        "nvnQueueBuilderGetDevice",
        "nvnQueueBuilderGetFlags",
        "nvnQueueBuilderGetMemory",
        "nvnQueueBuilderGetMemorySize",
        "nvnQueueBuilderGetQueueMemorySize",
        "nvnQueueBuilderGetQueuePriority",
        "nvnQueueBuilderSetCommandFlushThreshold",
        "nvnQueueBuilderSetCommandMemorySize",
        "nvnQueueBuilderSetComputeMemorySize",
        "nvnQueueBuilderSetControlMemorySize",
        "nvnQueueBuilderSetDefaults",
        "nvnQueueBuilderSetDevice",
        "nvnQueueBuilderSetFlags",
        "nvnQueueBuilderSetQueueMemory",
        "nvnQueueBuilderSetQueuePriority",
        "nvnQueueFenceSync",
        "nvnQueueFinalize",
        "nvnQueueFinish",
        "nvnQueueFlush",
        "nvnQueueGetError",
        "nvnQueueGetTotalCommandMemoryUsed",
        "nvnQueueGetTotalComputeMemoryUsed",
        "nvnQueueGetTotalControlMemoryUsed",
        "nvnQueueInitialize",
        "nvnQueuePresentTexture",
        "nvnQueueResetMemoryUsageCounts",
        "nvnQueueSetDebugLabel",
        "nvnQueueSetTimeoutNVX",
        "nvnQueueSetTimesliceNVX",
        "nvnQueueSubmitCommands",
        "nvnQueueWaitSync",
        "nvnSamplerBuilderGetBorderColor",
        "nvnSamplerBuilderGetBorderColori",
        "nvnSamplerBuilderGetBorderColorui",
        "nvnSamplerBuilderGetCompare",
        "nvnSamplerBuilderGetDevice",
        "nvnSamplerBuilderGetLodBias",
        "nvnSamplerBuilderGetLodClamp",
        "nvnSamplerBuilderGetLodSnap",
        "nvnSamplerBuilderGetMaxAnisotropy",
        "nvnSamplerBuilderGetMinMagFilter",
        "nvnSamplerBuilderGetReductionFilter",
        "nvnSamplerBuilderGetWrapMode",
        "nvnSamplerBuilderSetBorderColor",
        "nvnSamplerBuilderSetBorderColori",
        "nvnSamplerBuilderSetBorderColorui",
        "nvnSamplerBuilderSetCompare",
        "nvnSamplerBuilderSetDefaults",
        "nvnSamplerBuilderSetDevice",
        "nvnSamplerBuilderSetLodBias",
        "nvnSamplerBuilderSetLodClamp",
        "nvnSamplerBuilderSetLodSnap",
        "nvnSamplerBuilderSetMaxAnisotropy",
        "nvnSamplerBuilderSetMinMagFilter",
        "nvnSamplerBuilderSetReductionFilter",
        "nvnSamplerBuilderSetWrapMode",
        "nvnSamplerCompare",
        "nvnSamplerFinalize",
        "nvnSamplerGetBorderColor",
        "nvnSamplerGetBorderColori",
        "nvnSamplerGetBorderColorui",
        "nvnSamplerGetCompare",
        "nvnSamplerGetDebugID",
        "nvnSamplerGetLodBias",
        "nvnSamplerGetLodClamp",
        "nvnSamplerGetMaxAnisotropy",
        "nvnSamplerGetMinMagFilter",
        "nvnSamplerGetReductionFilter",
        "nvnSamplerGetWrapMode",
        "nvnSamplerInitialize",
        "nvnSamplerPoolFinalize",
        "nvnSamplerPoolGetMemoryOffset",
        "nvnSamplerPoolGetMemoryPool",
        "nvnSamplerPoolGetSize",
        "nvnSamplerPoolInitialize",
        "nvnSamplerPoolRegisterSampler",
        "nvnSamplerPoolRegisterSamplerBuilder",
        "nvnSamplerPoolSetDebugLabel",
        "nvnSamplerSetDebugLabel",
        "nvnSetExternalDebuggerEnabledNVX",
        "nvnSetGLInteropNVX",
        "nvnSyncCreateGLSync",
        "nvnSyncFinalize",
        "nvnSyncGetNvRmSyncNVX",
        "nvnSyncGetSyncpointsCountNVX",
        "nvnSyncGetSyncpointsNVX",
        "nvnSyncInitialize",
        "nvnSyncInitializeFromFencedGLSync",
        "nvnSyncInitializeFromNvRmSyncNVX",
        "nvnSyncSetDebugLabel",
        "nvnSyncSetSyncpointsNVX",
        "nvnSyncWait",
        "nvnTextureBuilderGetDepth",
        "nvnTextureBuilderGetDepthStencilMode",
        "nvnTextureBuilderGetDevice",
        "nvnTextureBuilderGetFlags",
        "nvnTextureBuilderGetFormat",
        "nvnTextureBuilderGetGLTextureName",
        "nvnTextureBuilderGetHeight",
        "nvnTextureBuilderGetLevels",
        "nvnTextureBuilderGetMemoryOffset",
        "nvnTextureBuilderGetMemoryPool",
        "nvnTextureBuilderGetPackagedTextureData",
        "nvnTextureBuilderGetPackagedTextureLayout",
        "nvnTextureBuilderGetRawStorageClass",
        "nvnTextureBuilderGetSamples",
        "nvnTextureBuilderGetSparseTileLayout",
        "nvnTextureBuilderGetStorageAlignment",
        "nvnTextureBuilderGetStorageClass",
        "nvnTextureBuilderGetStorageSize",
        "nvnTextureBuilderGetStride",
        "nvnTextureBuilderGetSwizzle",
        "nvnTextureBuilderGetTarget",
        "nvnTextureBuilderGetWidth",
        "nvnTextureBuilderGetZCullStorageSize",
        "nvnTextureBuilderSetDefaults",
        "nvnTextureBuilderSetDepth",
        "nvnTextureBuilderSetDepthStencilMode",
        "nvnTextureBuilderSetDevice",
        "nvnTextureBuilderSetFlags",
        "nvnTextureBuilderSetFormat",
        "nvnTextureBuilderSetGLTextureName",
        "nvnTextureBuilderSetHeight",
        "nvnTextureBuilderSetLevels",
        "nvnTextureBuilderSetPackagedTextureData",
        "nvnTextureBuilderSetPackagedTextureLayout",
        "nvnTextureBuilderSetSamples",
        "nvnTextureBuilderSetSize1D",
        "nvnTextureBuilderSetSize2D",
        "nvnTextureBuilderSetSize3D",
        "nvnTextureBuilderSetStorage",
        "nvnTextureBuilderSetStride",
        "nvnTextureBuilderSetSwizzle",
        "nvnTextureBuilderSetTarget",
        "nvnTextureBuilderSetWidth",
        "nvnTextureCompare",
        "nvnTextureFinalize",
        "nvnTextureFlushTexels",
        "nvnTextureGetDebugID",
        "nvnTextureGetDepth",
        "nvnTextureGetDepthStencilMode",
        "nvnTextureGetFlags",
        "nvnTextureGetFormat",
        "nvnTextureGetHeight",
        "nvnTextureGetLevels",
        "nvnTextureGetMemoryOffset",
        "nvnTextureGetMemoryPool",
        "nvnTextureGetNvRmSurfaceNVX",
        "nvnTextureGetRawStorageClass",
        "nvnTextureGetSamples",
        "nvnTextureGetSparseTileLayout",
        "nvnTextureGetStorageClass",
        "nvnTextureGetStorageSize",
        "nvnTextureGetStride",
        "nvnTextureGetSwizzle",
        "nvnTextureGetTarget",
        "nvnTextureGetTextureAddress",
        "nvnTextureGetViewOffset",
        "nvnTextureGetWidth",
        "nvnTextureGetZCullStorageSize",
        "nvnTextureInitialize",
        "nvnTextureInvalidateTexels",
        "nvnTexturePoolFinalize",
        "nvnTexturePoolGetMemoryOffset",
        "nvnTexturePoolGetMemoryPool",
        "nvnTexturePoolGetSize",
        "nvnTexturePoolInitialize",
        "nvnTexturePoolRegisterImage",
        "nvnTexturePoolRegisterTexture",
        "nvnTexturePoolSetDebugLabel",
        "nvnTextureReadTexels",
        "nvnTextureReadTexelsStrided",
        "nvnTextureSetDebugLabel",
        "nvnTextureViewCompare",
        "nvnTextureViewGetDepthStencilMode",
        "nvnTextureViewGetFormat",
        "nvnTextureViewGetLayers",
        "nvnTextureViewGetLevels",
        "nvnTextureViewGetSwizzle",
        "nvnTextureViewGetTarget",
        "nvnTextureViewSetDefaults",
        "nvnTextureViewSetDepthStencilMode",
        "nvnTextureViewSetFormat",
        "nvnTextureViewSetLayers",
        "nvnTextureViewSetLevels",
        "nvnTextureViewSetSwizzle",
        "nvnTextureViewSetTarget",
        "nvnTextureWriteTexels",
        "nvnTextureWriteTexelsStrided",
        "nvnVertexAttribStateGetFormat",
        "nvnVertexAttribStateGetStreamIndex",
        "nvnVertexAttribStateSetDefaults",
        "nvnVertexAttribStateSetFormat",
        "nvnVertexAttribStateSetStreamIndex",
        "nvnVertexStreamStateGetDivisor",
        "nvnVertexStreamStateGetStride",
        "nvnVertexStreamStateSetDefaults",
        "nvnVertexStreamStateSetDivisor",
        "nvnVertexStreamStateSetStride",
        "nvnWindowAcquireTexture",
        "nvnWindowBuilderGetDevice",
        "nvnWindowBuilderGetNativeWindow",
        "nvnWindowBuilderGetNumActiveTextures",
        "nvnWindowBuilderGetNumTextures",
        "nvnWindowBuilderGetPresentInterval",
        "nvnWindowBuilderGetTexture",
        "nvnWindowBuilderSetDefaults",
        "nvnWindowBuilderSetDevice",
        "nvnWindowBuilderSetNativeWindow",
        "nvnWindowBuilderSetNumActiveTextures",
        "nvnWindowBuilderSetPresentInterval",
        "nvnWindowBuilderSetTextures",
        "nvnWindowFinalize",
        "nvnWindowGetCrop",
        "nvnWindowGetNativeWindow",
        "nvnWindowGetNumActiveTextures",
        "nvnWindowGetNumTextures",
        "nvnWindowGetPresentInterval",
        "nvnWindowInitialize",
        "nvnWindowSetCrop",
        "nvnWindowSetDebugLabel",
        "nvnWindowSetNumActiveTextures",
        "nvnWindowSetPresentInterval",
    ];

    /// Matches ^[wLfd?]*:[vwLf]$.
    fn well_formed(s: &str) -> bool {
        let Some((args, ret)) = s.split_once(':') else { return false };
        args.chars().all(|c| "wLfd?".contains(c)) && ret.len() == 1 && "vwLf".contains(ret)
    }

    #[test]
    fn every_entry_is_well_formed() {
        for n in NAMES {
            let s = signature(n).unwrap_or_else(|| panic!("{n} has no signature"));
            assert!(well_formed(s), "{n}: {s}");
        }
        assert_eq!(signature("nvnNotAProc"), None);
    }

    #[test]
    fn examples() {
        assert_eq!(signature("nvnCommandBufferDrawElements"), Some("wwwwL:v"));
        assert_eq!(signature("nvnBufferGetAddress"), Some("w:L"));
        assert_eq!(signature("nvnDeviceGetTextureHandle"), Some("www:L"));
        assert_eq!(signature("nvnCommandBufferSetLineWidth"), Some("wf:v"));
        assert_eq!(signature("nvnCommandBufferClearDepthStencil"), Some("wfwww:v"));
    }
}
