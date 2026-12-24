`default_nettype none

// Function Unit - FPnew wrapper
//
// FPnew uses a top-down handshake at its input port:
//     in_ready_o = in_valid_i & opgrp_in_ready[op_i]
// i.e. the FPU's ready depends combinationally on the incoming valid. This
// wrapper instead exposes a bottom-up handshake at both of its boundaries:
//   * input:  in_ready_o must not depend on in_valid_i
//   * output: out_valid_o may depend on out_ready_i
//
// A single-entry skid register on each side of the FPU performs the conversion.
// Both sides always register (no combinational pass-through), which keeps the
// external operation / valid / result off the FPU's combinational paths and
// costs one cycle of latency. The ready/valid expressions still allow a slot to
// be drained and refilled on the same edge, so throughput is unaffected.
//
// Divisions and square roots do not go to FPnew, but to simd_divsqrt.sv, which
// sits between the same two skid registers.

module fu_fpnew
    import params_pkg::*;
    import control_unit_pkg::*;
    import core_pkg::*;
#(
    localparam FPU_WIDTH = N_THREADS * RLEN
) (
    input wire logic clk,
    input wire logic rst_n,

    input wire logic in_valid_i,
    output logic in_ready_o,
    input wire fu_operation_s in_operation_i,

    output logic out_valid_o,
    input wire logic out_ready_i,
    output fu_result_s out_result_o
);

    typedef struct packed {
        seq_t seq;
        warp_id_t warp_id;
        pc_t pc;
        simd_mask_t mask;
        instr_s instr;
    } tag_s;

    // - FPU input skid register
    //
    // Every operation is registered before reaching the FPU. Upstream is told
    // ready when the slot is empty, or when the slot is being drained this
    // cycle, so it can be drained and refilled on the same edge.

    logic in_skid_valid_r;
    fu_operation_s in_skid_operation_r;

    logic fpu_in_valid_w;
    logic fpu_in_ready_w;
    logic fpu_in_fire_w;
    logic in_fire_w;

    assign fpu_in_valid_w = in_skid_valid_r;

    // FPU accepted the buffered operation this cycle.
    assign fpu_in_fire_w = fpu_in_valid_w & fpu_in_ready_w;

    // Bottom-up: ready only depends on registered state and the FPU's own
    // (registered) operation, never on in_valid_i.
    assign in_ready_o = !in_skid_valid_r | fpu_in_fire_w;
    assign in_fire_w  = in_valid_i & in_ready_o;

    always_ff @(posedge clk) begin
        if (!rst_n) begin
            in_skid_valid_r <= 1'b0;
            in_skid_operation_r <= 'x;
        end else if (fpu_in_fire_w) begin
            // Slot drained: refill it if upstream delivered a new operation.
            in_skid_valid_r <= in_fire_w;
            if (in_fire_w) begin
                in_skid_operation_r <= in_operation_i;
            end
        end else if (in_fire_w) begin
            // Slot was empty: latch the incoming operation.
            in_skid_valid_r <= 1'b1;
            in_skid_operation_r <= in_operation_i;
        end
    end

    // - FPU input signals (all driven from the skid register)

    logic [2:0][FPU_WIDTH-1:0] fpu_operands;
    always_comb begin
        fpu_operands = 'x;
        if (fpu_in_valid_w) begin
            for (integer I = 0; I < N_THREADS; I++) begin
                // FIXME: Vivado gives unnecessary warnings, even when these unique cases don't execute because fpu_in_valid_w=0
                unique case(in_skid_operation_r.instr.fpu_op0_sel)
                    FPU_OP0_SEL_RS1: fpu_operands[0][I*RLEN +: RLEN] = in_skid_operation_r.rs1_data[I];
                endcase
                unique case(in_skid_operation_r.instr.fpu_op1_sel)
                    FPU_OP1_SEL_RS1: fpu_operands[1][I*RLEN +: RLEN] = in_skid_operation_r.rs1_data[I];
                    FPU_OP1_SEL_RS2: fpu_operands[1][I*RLEN +: RLEN] = in_skid_operation_r.rs2_data[I];
                endcase
                unique case(in_skid_operation_r.instr.fpu_op2_sel)
                    FPU_OP2_SEL_RS2: fpu_operands[2][I*RLEN +: RLEN] = in_skid_operation_r.rs2_data[I];
                    FPU_OP2_SEL_RS3: fpu_operands[2][I*RLEN +: RLEN] = in_skid_operation_r.rs3_data[I];
                endcase
            end
        end
    end

    // INFO: For simplicity, we hard code dynamic to RNE. There is not much benefit to dynamic in a GPGPU, I think.
    fpnew_pkg::roundmode_e fpu_rnd_mode;
    assign fpu_rnd_mode = in_skid_operation_r.instr.fpu_roundmode == 3'b111 ? fpnew_pkg::RNE : fpnew_pkg::roundmode_e'(in_skid_operation_r.instr.fpu_roundmode);

    // FIXME: I am unsure if SIMD mask should be all ones, or match the thread mask.
    //        I think both would work? Keep it all ones unless it becomes clear that it needs to be the mask.
    logic [N_THREADS-1:0] fpu_simd_mask;
    assign fpu_simd_mask = '1;

    tag_s in_tag_w;
    assign in_tag_w = '{
        seq: in_skid_operation_r.seq,
        warp_id: in_skid_operation_r.warp_id,
        pc: in_skid_operation_r.pc,
        mask: in_skid_operation_r.mask,
        instr: in_skid_operation_r.instr
    };

    // - Choice between FPnew and simd_divsqrt

    logic in_is_divsqrt_w;
    assign in_is_divsqrt_w = in_skid_operation_r.instr.fpu_opcode == fpnew_pkg::DIV ||
        in_skid_operation_r.instr.fpu_opcode == fpnew_pkg::SQRT;

    logic fpnew_in_ready_w;
    logic divsqrt_in_ready_w;
    assign fpu_in_ready_w = in_is_divsqrt_w ? divsqrt_in_ready_w : fpnew_in_ready_w;

    // -- FPU declaration

    localparam fpnew_pkg::fpu_features_t FPU_FEATURES = '{
        Width:           FPU_WIDTH,
        EnableVectors:   1'b1,
        EnableNanBox:    1'b1,
        FpFmtMask:       5'b10000,
        IntFmtMask:      4'b0010
    };

    localparam fpnew_pkg::fpu_implementation_t FPU_IMPLEMENTATION = '{
        PipeRegs: '{
            '{default: 32'd1}, // ADDMUL
            '{default: 32'd1}, // DIVSQRT
            '{default: 32'd1}, // NONCOMP
            '{default: 32'd1}  // CONV
        },
        UnitTypes: '{
            '{default: fpnew_pkg::PARALLEL}, // ADDMUL - Merged or Parallel
            '{default: fpnew_pkg::DISABLED}, // DIVSQRT - see simd_divsqrt.sv
            '{default: fpnew_pkg::PARALLEL}, // NONCOMP - Parallel
            '{default: fpnew_pkg::MERGED}    // CONV - Merged
        },
        PipeConfig: fpnew_pkg::INSIDE
    };

    logic [FPU_WIDTH-1:0] result_1d_w;
    logic fpu_out_valid_w;
    logic fpu_out_ready_w;

    fpnew_pkg::status_t [N_THREADS-1:0] status_w;
    tag_s out_tag_w;

    // A division goes first. It has taken long enough, and FPnew can wait.
    logic fpnew_out_valid_w;
    logic divsqrt_out_valid_w;
    logic [FPU_WIDTH-1:0] fpnew_result_w;
    logic [FPU_WIDTH-1:0] divsqrt_result_w;
    fpnew_pkg::status_t [N_THREADS-1:0] fpnew_status_w;
    fpnew_pkg::status_t [N_THREADS-1:0] divsqrt_status_w;
    tag_s fpnew_tag_w;
    tag_s divsqrt_tag_w;

    assign fpu_out_valid_w = divsqrt_out_valid_w || fpnew_out_valid_w;
    assign result_1d_w     = divsqrt_out_valid_w ? divsqrt_result_w : fpnew_result_w;
    assign status_w        = divsqrt_out_valid_w ? divsqrt_status_w : fpnew_status_w;
    assign out_tag_w       = divsqrt_out_valid_w ? divsqrt_tag_w : fpnew_tag_w;

    // - FPU output skid register
    //
    // Every result is registered before reaching downstream. The FPU is told
    // ready when the slot is empty, or when the slot is drained this cycle, so
    // it can be drained and refilled on the same edge. out_valid_o is therefore
    // registered and independent of out_ready_i.

    logic out_skid_valid_r;
    logic [FPU_WIDTH-1:0] out_skid_result_r;
    fpnew_pkg::status_t [N_THREADS-1:0] out_skid_status_r;
    tag_s out_skid_tag_r;

    logic out_fire_w;
    logic fpu_out_fire_w;

    assign out_valid_o    = out_skid_valid_r;
    assign out_fire_w     = out_valid_o & out_ready_i;
    assign fpu_out_fire_w = fpu_out_valid_w & fpu_out_ready_w;

    // Accept from the FPU when the slot is empty, or when it is drained now.
    assign fpu_out_ready_w = !out_skid_valid_r | out_fire_w;

    always_ff @(posedge clk) begin
        if (!rst_n) begin
            out_skid_valid_r <= 1'b0;
            out_skid_result_r <= 'x;
            out_skid_status_r <= 'x;
            out_skid_tag_r <= 'x;
        end else if (fpu_out_fire_w) begin
            // Slot filled, or refilled after being consumed this cycle.
            out_skid_valid_r <= 1'b1;
            out_skid_result_r <= result_1d_w;
            out_skid_status_r <= status_w;
            out_skid_tag_r <= out_tag_w;
        end else if (out_fire_w) begin
            // Slot drained by downstream with no new FPU result.
            out_skid_valid_r <= 1'b0;
        end
    end

    // - FPU instantiation

    fpnew_top #(
        .Features       (FPU_FEATURES),
        .Implementation (FPU_IMPLEMENTATION),
        .TagType        ( tag_s ),
        .TrueSIMDClass  ( 1 )
    ) u_fpu (
    	.clk_i         (clk),
    	.rst_ni        (rst_n),
    	.operands_i    (fpu_operands),
    	.rnd_mode_i    (fpu_rnd_mode),
    	.op_i          (in_skid_operation_r.instr.fpu_opcode),
    	.op_mod_i      (in_skid_operation_r.instr.fpu_op_modifier),
    	.src_fmt_i     (fpnew_pkg::FP32),
    	.dst_fmt_i     (fpnew_pkg::FP32),
    	.int_fmt_i     (fpnew_pkg::INT32),
    	.vectorial_op_i(1'b1),
    	.simd_mask_i   (fpu_simd_mask),
    	.tag_i         (in_tag_w),
    	.in_valid_i    (fpu_in_valid_w && !in_is_divsqrt_w),
    	.in_ready_o    (fpnew_in_ready_w),
    	.flush_i       (1'b0),
    	.result_o      (fpnew_result_w),
    	.status_o      (fpnew_status_w),
    	.tag_o         (fpnew_tag_w),
        .out_valid_o   (fpnew_out_valid_w),
    	.out_ready_i   (fpu_out_ready_w && !divsqrt_out_valid_w),

     // slang lint_off empty-output-connection
    	.busy_o        ()
     // slang lint_on empty-output-connection
    );

    simd_divsqrt #(
        .TAG_TYPE(tag_s)
    ) u_divsqrt (
        .clk        (clk),
        .rst_n      (rst_n),
        .in_valid_i (fpu_in_valid_w && in_is_divsqrt_w),
        .in_ready_o (divsqrt_in_ready_w),
        .op_i       (in_skid_operation_r.instr.fpu_opcode),
        .rnd_mode_i (fpu_rnd_mode),
        .rs1_data_i (in_skid_operation_r.rs1_data),
        .rs2_data_i (in_skid_operation_r.rs2_data),
        .tag_i      (in_tag_w),
        .out_valid_o(divsqrt_out_valid_w),
        .out_ready_i(fpu_out_ready_w),
        .result_o   (divsqrt_result_w),
        .status_o   (divsqrt_status_w),
        .tag_o      (divsqrt_tag_w)
    );

    // - Result assembly

    simd_data_t result_2d_w;

    generate
        for (genvar i = 0; i < N_THREADS; i++) begin : gen_result
            assign result_2d_w[i] = out_skid_result_r[i*RLEN +: RLEN];
        end
    endgenerate

    assign out_result_o = '{
        seq: out_skid_tag_r.seq,
        warp_id: out_skid_tag_r.warp_id,
        pc: out_skid_tag_r.pc,
        mask: out_skid_tag_r.mask,
        instr: out_skid_tag_r.instr,
        fpu_status: out_skid_status_r,
        wb_result: result_2d_w,
        csrw_result: 'x,
        use_uwb: '0,
        uwb_result: 'x
    };

endmodule

`default_nettype wire
