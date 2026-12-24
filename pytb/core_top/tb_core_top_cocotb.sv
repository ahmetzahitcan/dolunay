`default_nettype none

// The harness of the core testbench.
//
// It holds the core and the memory its instructions come from. Beyond the
// clock and the reset, nothing drives the core but the kernel it runs. The
// testbench only has to see what the core did, and only SystemVerilog knows
// where that is, so the harness gives it names:
//
//   * commit_*: what the core committed, at most one instruction in a cycle,
//   * peek_*:   a part of the state, for when the kernel is over. It is taken at
//               the rising edge of peek_i. If it were combinational, the
//               simulator would work it out in every cycle, and take several
//               times as long.
//
// Nothing is compared here, and nothing is printed.

module tb_core_top_cocotb
    import params_pkg::*;
    import control_unit_pkg::*;
    import core_pkg::*;
#(
    parameter int IROM_SIZE = 4096
)(
    // These ports are all that cocotb can reach: see public_signals in
    // testbench.toml.
    /* verilator public_flat_rw_on */
    input wire logic clk,
    input wire logic rst_n,

    output int param_n_warps_o,
    output int param_n_threads_o,
    output int param_spad_size_o,

    // The instruction that was committed in the previous cycle, if any. It is
    // shown a cycle late because fflags has its new value only then.
    output logic                      commit_valid_o,
    output warp_id_t                  commit_warp_o,
    output logic [RLEN-1:0]           commit_pc_o,
    output simd_mask_t                commit_mask_o,
    output logic                      commit_writes_reg_o, // x0 does not count
    output regfile_sel_e              commit_regfile_o,
    output reg_id_t                   commit_reg_o,
    output simd_data_t                commit_data_o,
    output logic                      commit_writes_fflags_o,
    output logic [N_THREADS-1:0][7:0] commit_fflags_o,
    output sim__disasm_t              commit_disasm_o,

    input wire logic                   peek_i,

    // The registers of a warp: one of them, on every thread. Its fflags, the PC
    // of the path each thread is in, and the threads of the active path.
    input wire warp_id_t               peek_warp_i,
    input wire regfile_sel_e           peek_regfile_i,
    input wire reg_id_t                peek_reg_i,
    output simd_data_t                 peek_reg_o,
    output logic [N_THREADS-1:0][7:0]  peek_fflags_o,
    output logic [N_THREADS-1:0][RLEN-1:0] peek_pc_o,
    output simd_mask_t                 peek_active_o,

    // The words of the scratchpad from this address on, one for each bank. The
    // address has to be a multiple of their size.
    input wire logic [RLEN-1:0]        peek_spad_addr_i,
    output logic [N_SPAD_BANKS-1:0][RLEN-1:0] peek_spad_o
    /* verilator public_off */
);

    assign param_n_warps_o   = N_WARPS;
    assign param_n_threads_o = N_THREADS;
    assign param_spad_size_o = N_SPAD_BANKS * SPAD_BANK_DEPTH * ADDR_ALIGN;

    // ---------------------------------------------------------------------------
    // The core and its instruction memory
    // ---------------------------------------------------------------------------

    // The testbench writes the kernel here while the core is in reset.
    logic [RLEN-1:0] irom_r [0:IROM_SIZE/PC_ALIGN-1] /* verilator public_flat_rw */;

    logic [$clog2(IROM_SIZE)-1:Z_PC] irom_addr_w;
    logic [RLEN-1:0] irom_data_r;
    always_ff @(posedge clk) irom_data_r <= irom_r[irom_addr_w];

    core_top #(
        .WRAM_SIZE(4096),
        .IROM_SIZE(IROM_SIZE)
    ) core (
        .clk          (clk),
        .rst_n        (rst_n),
        .start_i      (1'b0),
        .ready_o      (),
        .wram_addr_o  (),
        .wram_wdata_o (),
        .wram_wen_o   (),
        .wram_rdata_i ('0),
        .irom_addr_a_o(irom_addr_w),
        .irom_data_a_i(irom_data_r),
        .irom_addr_b_o(),
        .irom_data_b_i('0)
    );

    // ---------------------------------------------------------------------------
    // What the core commits
    // ---------------------------------------------------------------------------

    fu_result_s commit_r;

    always_ff @(posedge clk) begin
        commit_valid_o <= rst_n && core.u_core_backend.cm_stage_valid_r;
        commit_r       <= core.u_core_backend.cm_fu_result_r;
    end

    assign commit_warp_o   = commit_r.warp_id;
    assign commit_pc_o     = {commit_r.pc, {Z_PC{1'b0}}};
    assign commit_mask_o   = commit_r.mask;
    assign commit_disasm_o = commit_r.instr.sim__disasm;

    assign commit_writes_reg_o = commit_r.instr.rd_used &&
        !(commit_r.instr.rd_regfile == REGFILE_SEL_I && commit_r.instr.rd_idx == 0);
    assign commit_regfile_o = commit_r.instr.rd_regfile;
    assign commit_reg_o     = commit_r.instr.rd_idx;
    assign commit_data_o    = commit_r.use_uwb ? {N_THREADS{commit_r.uwb_result}} : commit_r.wb_result;

    assign commit_writes_fflags_o = commit_r.instr.fflags_update != FFLAGS_UPDATE_NONE;

    for (genvar t = 0; t < N_THREADS; t++) begin : gen_fflags
        assign commit_fflags_o[t] = 8'(core.fflags_w[commit_r.warp_id][t]);
    end

    // ---------------------------------------------------------------------------
    // The registers and the paths
    // ---------------------------------------------------------------------------

    for (genvar t = 0; t < N_THREADS; t++) begin : gen_regs
        always_ff @(posedge peek_i) begin
            peek_fflags_o[t] <= 8'(core.fflags_w[peek_warp_i][t]);
            peek_reg_o[t]    <= core.u_register_file.gen_threads[t].regs_r[
                get_phys_reg_id(peek_warp_i, peek_regfile_i, peek_reg_i)];
        end
    end

    logic [N_WARPS-1:0][N_THREADS-1:0][RLEN-1:0] thread_pc_r;
    simd_mask_t [N_WARPS-1:0]                    active_r;

    for (genvar w = 0; w < N_WARPS; w++) begin : gen_paths
        always_ff @(posedge peek_i) begin
            active_r[w] <= core.u_core_frontend.gen_thread_schedulers[w].u_thread_scheduler.mask_o;
            for (int p = 0; p < N_THREADS; p++) begin
                for (int t = 0; t < N_THREADS; t++) begin
                    if (core.u_core_frontend.gen_thread_schedulers[w].u_thread_scheduler.mask_list_r[p][t]) begin
                        thread_pc_r[w][t] <= {
                            core.u_core_frontend.gen_thread_schedulers[w].u_thread_scheduler.pc_list_r[p],
                            {Z_PC{1'b0}}
                        };
                    end
                end
            end
        end
    end

    assign peek_pc_o     = thread_pc_r[peek_warp_i];
    assign peek_active_o = active_r[peek_warp_i];

    // ---------------------------------------------------------------------------
    // The scratchpad
    //
    // The mapping of params_pkg puts consecutive words in different banks, so a
    // word can be read from every bank at once.
    // ---------------------------------------------------------------------------

    logic [N_SPAD_BANKS-1:0][W_SPAD_BANKS-1:0]                bank_of_word_w;
    logic [N_SPAD_BANKS-1:0][W_SPAD_BANK_ADDR-1:Z_ADDR]       bank_addr_w;
    logic [N_SPAD_BANKS-1:0][RLEN-1:0]                        bank_data_r;

    always_comb begin
        bank_addr_w = '0;
        for (int i = 0; i < N_SPAD_BANKS; i++) begin
            bank_of_word_w[i] = spad_bank_of(peek_spad_addr_i + RLEN'(i * ADDR_ALIGN));
            bank_addr_w[bank_of_word_w[i]] = spad_offset_of(peek_spad_addr_i + RLEN'(i * ADDR_ALIGN));
        end
    end

    for (genvar b = 0; b < N_SPAD_BANKS; b++) begin : gen_banks
        always_ff @(posedge peek_i) begin
            bank_data_r[b] <= core.u_scratchpad.gen_bank[b].ram.mem_r[bank_addr_w[b]];
        end
    end

    always_comb begin
        for (int i = 0; i < N_SPAD_BANKS; i++) begin
            peek_spad_o[i] = bank_data_r[bank_of_word_w[i]];
        end
    end

endmodule

`default_nettype wire
